//! The boat.dev provider: each computer is a boat sandbox, a full Ubuntu virtual machine with a
//! desktop. Sleep is a boat stop (the disk is kept as a snapshot), wake is a resume.
//!
//! Every call uses the boat account of the computer's space: an API key (its `BOAT_API_KEY`
//! secret) or a boat sign-in ([`oauth`]), so each space's boxes bill its own boat account. Sandboxes are made with `noEnv`, so nothing else
//! from that account (environment secrets, logins) reaches the box the agent drives.
//!
//! boat runs commands as its own user from a shell string, without standard input. [`Boat::exec`]
//! turns an argv into that string, runs it as root in `/root` with `sudo`, and stages standard
//! input in a temporary file first. Commands longer than boat's synchronous limit run detached and
//! are followed on the attach stream.
//!
//! The screen is boat's own desktop stream: [`Boat::desktop_url`] asks for a fresh, short-lived
//! URL each time someone opens it.

pub(crate) mod oauth;

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::StreamExt as _;
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use super::provider::{
    BoatAccount, BoxSpec, BoxState, ComputerProviderInfo, ComputerProviderKind, Connection,
    ExecOutput, ExecRequest, ProviderError, ScreenKind,
};

pub(crate) const NAME: &str = "boat.dev";
/// The secret that holds a person's boat API key.
pub const API_KEY_SECRET: &str = "BOAT_API_KEY";
/// The image name that means "boat's own Ubuntu desktop". Anything else is a saved snapshot.
pub(crate) const BASE_IMAGE: &str = "ubuntu";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// A resume or a first start usually takes seconds; a new machine can take a few minutes.
const READY_TIMEOUT: Duration = Duration::from_mins(5);
const POLL_EVERY: Duration = Duration::from_secs(2);
/// boat's longest synchronous command.
const MAX_SYNC_SECS: u64 = 600;
/// boat waits up to 60 s for a starting sandbox before it runs a command.
const START_SLACK: Duration = Duration::from_secs(75);
/// Extra time past a command's own deadline, for `timeout -k` and the round trip.
const EXEC_SLACK_SECS: u64 = 15;
/// Standard input goes to the box in chunks of this many bytes (before base64).
const STDIN_CHUNK: usize = 96 * 1024;
/// Trial accounts must have an auto-stop; Tuttofare's own sweep stops the box sooner.
const TRIAL_TTL_SECS: u64 = 2 * 60 * 60;
/// How often a retryable failure (the box still restoring its disk) is tried again.
const RETRIES: u32 = 5;

#[derive(Debug, Clone)]
pub(crate) struct Boat {
    base_url: String,
    http: reqwest::Client,
    /// Whether this server can sign in to boat, besides taking API keys.
    signs_in: bool,
}

/// One space's boat account.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Session<'a> {
    boat: &'a Boat,
    account: Option<&'a BoatAccount>,
}

impl Boat {
    #[must_use]
    pub(crate) fn new(base_url: &str, signs_in: bool) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            http: crate::runtime::http_client(None).unwrap_or_default(),
            signs_in,
        }
    }

    pub(crate) const fn session<'a>(&'a self, account: Option<&'a BoatAccount>) -> Session<'a> {
        Session {
            boat: self,
            account,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sandbox {
    id: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SandboxEnvelope {
    sandbox: Sandbox,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommandResult {
    exit_code: Option<i32>,
    #[serde(default)]
    stdout: String,
    #[serde(default)]
    stderr: String,
    #[serde(default)]
    stdout_truncated: bool,
    #[serde(default)]
    stderr_truncated: bool,
    #[serde(default)]
    timed_out: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommandStarted {
    process_id: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AttachFrame {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    data: String,
    exit_code: Option<i32>,
    stdout_offset: Option<u64>,
    stderr_offset: Option<u64>,
    next_offset: Option<u64>,
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Desktop {
    desktop_url: Option<String>,
    #[serde(default)]
    provisioning: bool,
}

/// A refusal from boat: its HTTP status, stable `code` and message.
#[derive(Debug)]
struct Refusal {
    status: StatusCode,
    code: String,
    message: String,
    retryable: bool,
    retry_after: Option<Duration>,
}

impl Refusal {
    fn into_error(self) -> ProviderError {
        if self.status == StatusCode::UNAUTHORIZED {
            return ProviderError::Unavailable(
                NAME,
                "boat refused the space's credentials. Connect boat.dev again in Settings, Computers."
                    .to_owned(),
            );
        }
        if self.status == StatusCode::PAYMENT_REQUIRED {
            return ProviderError::Unavailable(NAME, self.message);
        }
        ProviderError::Failed(format!("boat: {} ({})", self.message, self.code))
    }
}

enum Answer {
    Ok(reqwest::Response),
    Refused(Refusal),
}

impl Session<'_> {
    /// The bearer token to send, renewed first when `refused` is the sign-in's token boat just
    /// refused.
    async fn token(&self, refused: Option<&str>) -> Result<String, ProviderError> {
        match self.account {
            None => Err(ProviderError::Unavailable(
                NAME,
                "connect boat.dev in Settings, Computers".to_owned(),
            )),
            Some(BoatAccount::ApiKey(key)) => Ok(key.clone()),
            Some(BoatAccount::SignedIn { oauth, space_id }) => {
                oauth.access_token(space_id, refused).await
            }
        }
    }

    pub(crate) async fn info(&self) -> ComputerProviderInfo {
        let (available, detail) = match self.probe().await {
            Ok(account) => (true, account),
            Err(error) => (false, Some(reason(&error))),
        };
        ComputerProviderInfo {
            kind: ComputerProviderKind::Boat,
            name: NAME.to_owned(),
            default_image: BASE_IMAGE.to_owned(),
            image_hint: format!(
                "{BASE_IMAGE} is boat's Ubuntu desktop, with Chrome and a screen you can watch and \
                 use. Or enter the name of a saved snapshot from your boat account."
            ),
            screen: ScreenKind::Embed,
            connection: match self.account {
                None => Connection::Missing,
                Some(BoatAccount::ApiKey(_)) => Connection::ApiKey,
                Some(BoatAccount::SignedIn { .. }) => Connection::SignedIn,
            },
            sign_in: self.boat.signs_in,
            default: false,
            available,
            detail,
        }
    }

    /// Checks the key; returns the account's email when boat gives one.
    async fn probe(&self) -> Result<Option<String>, ProviderError> {
        let response = self
            .call(Method::GET, "/me", None, Some(PROBE_TIMEOUT), &[])
            .await?;
        let me: Value = response.json().await.map_err(|error| failed(&error))?;
        Ok(me
            .pointer("/user/email")
            .or_else(|| me.get("email"))
            .and_then(Value::as_str)
            .map(str::to_owned))
    }

    pub(crate) async fn state(&self, id: &str) -> Result<BoxState, ProviderError> {
        match self.get(id).await? {
            None => Ok(BoxState::Missing),
            Some(sandbox) => Ok(box_state(&sandbox.state)),
        }
    }

    async fn get(&self, id: &str) -> Result<Option<Sandbox>, ProviderError> {
        match self
            .send(Method::GET, &format!("/sandboxes/{id}"), None, None, &[])
            .await?
        {
            Answer::Ok(response) => {
                let envelope: SandboxEnvelope =
                    response.json().await.map_err(|error| failed(&error))?;
                // A cancelled create is reported once, then answers 404.
                Ok(Some(envelope.sandbox).filter(|sandbox| sandbox.state != "cancelled"))
            }
            Answer::Refused(refusal) if refusal.status == StatusCode::NOT_FOUND => Ok(None),
            Answer::Refused(refusal) => Err(refusal.into_error()),
        }
    }

    /// Makes the sandbox. It starts at once; [`Self::wake`] waits until it is ready.
    pub(crate) async fn create(&self, spec: &BoxSpec) -> Result<String, ProviderError> {
        let mut body = json!({
            "name": format!("tuttofare-{}", spec.agent_id),
            "labels": {
                "tuttofare.computer": spec.computer_id,
                "tuttofare.agent": spec.agent_id,
            },
            // Tuttofare puts idle boxes to sleep itself.
            "ttlSeconds": null,
            "noEnv": true,
        });
        if spec.image != BASE_IMAGE
            && let Some(fields) = body.as_object_mut()
        {
            fields.insert("from".into(), Value::String(spec.image.clone()));
        }
        let answer = self
            .send(Method::POST, "/sandboxes", Some(&body), None, &[])
            .await?;
        let response = match answer {
            Answer::Ok(response) => response,
            Answer::Refused(refusal) if refusal.code == "trial_auto_stop_required" => {
                if let Some(fields) = body.as_object_mut() {
                    fields.insert("ttlSeconds".into(), json!(TRIAL_TTL_SECS));
                }
                self.call(Method::POST, "/sandboxes", Some(&body), None, &[])
                    .await?
            }
            Answer::Refused(refusal) => return Err(refusal.into_error()),
        };
        let envelope: SandboxEnvelope = response.json().await.map_err(|error| failed(&error))?;
        Ok(envelope.sandbox.id)
    }

    /// Resumes a stopped sandbox, then waits until it runs commands.
    pub(crate) async fn wake(&self, id: &str) -> Result<(), ProviderError> {
        let deadline = tokio::time::Instant::now() + READY_TIMEOUT;
        let mut resumed = false;
        loop {
            let sandbox = self.get(id).await?.ok_or_else(|| {
                ProviderError::Failed("boat: the sandbox no longer exists".into())
            })?;
            match sandbox.state.as_str() {
                "ready" | "idle" | "running" => return Ok(()),
                "error" if resumed => {
                    return Err(ProviderError::Failed(format!(
                        "boat: the sandbox failed to start: {}",
                        sandbox.error.as_deref().unwrap_or("no reason given")
                    )));
                }
                "archived" | "error" => {
                    match self
                        .send(
                            Method::POST,
                            &format!("/sandboxes/{id}/resume"),
                            None,
                            None,
                            &[],
                        )
                        .await?
                    {
                        Answer::Ok(_) => resumed = true,
                        // Still saving its disk; resume once the stop is done.
                        Answer::Refused(refusal) if refusal.code == "sandbox_stopping" => {}
                        Answer::Refused(refusal) => return Err(refusal.into_error()),
                    }
                }
                // Starting, or a stop still saving the disk.
                _ => {}
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(ProviderError::Failed(format!(
                    "boat: the sandbox was not ready after {} minutes (state {})",
                    READY_TIMEOUT.as_secs() / 60,
                    sandbox.state
                )));
            }
            tokio::time::sleep(POLL_EVERY).await;
        }
    }

    /// Stops the sandbox. boat saves its disk; programs stop.
    pub(crate) async fn stop(&self, id: &str) -> Result<(), ProviderError> {
        match self
            .send(
                Method::POST,
                &format!("/sandboxes/{id}/stop"),
                None,
                None,
                &[],
            )
            .await?
        {
            Answer::Ok(_) => Ok(()),
            // Already stopping or stopped.
            Answer::Refused(refusal) if refusal.status == StatusCode::CONFLICT => Ok(()),
            Answer::Refused(refusal) => Err(refusal.into_error()),
        }
    }

    /// Deletes the sandbox and its snapshots. A sandbox that is already gone is not an error.
    pub(crate) async fn remove(&self, id: &str) -> Result<(), ProviderError> {
        match self
            .send(
                Method::DELETE,
                &format!("/sandboxes/{id}"),
                None,
                None,
                &[("X-Ascii-Confirm-Delete", id)],
            )
            .await?
        {
            Answer::Ok(_) => Ok(()),
            Answer::Refused(refusal) if refusal.status == StatusCode::NOT_FOUND => Ok(()),
            Answer::Refused(refusal) => Err(refusal.into_error()),
        }
    }

    /// A fresh URL of the sandbox's desktop stream. It must be opened within 10 minutes.
    pub(crate) async fn desktop_url(&self, id: &str) -> Result<String, ProviderError> {
        let deadline = tokio::time::Instant::now() + REQUEST_TIMEOUT;
        loop {
            let response = self
                .call(
                    Method::POST,
                    &format!("/sandboxes/{id}/desktop"),
                    Some(&json!({})),
                    None,
                    &[],
                )
                .await?;
            let desktop: Desktop = response.json().await.map_err(|error| failed(&error))?;
            if let Some(url) = desktop.desktop_url.filter(|url| !url.is_empty()) {
                return Ok(url);
            }
            if !desktop.provisioning || tokio::time::Instant::now() >= deadline {
                return Err(ProviderError::Failed(
                    "boat did not give a desktop URL; try again in a moment".into(),
                ));
            }
            tokio::time::sleep(POLL_EVERY).await;
        }
    }

    pub(crate) async fn exec(
        &self,
        id: &str,
        request: ExecRequest,
    ) -> Result<ExecOutput, ProviderError> {
        let mut command = as_root(&request.argv);
        if let Some(input) = &request.stdin {
            let path = format!("/tmp/tuttofare-stdin-{}", uuid::Uuid::now_v7());
            for chunk in stage_stdin(&path, input) {
                let staged = self.run_sync(id, &chunk, 60).await?;
                if staged.exit_code != Some(0) {
                    return Err(ProviderError::Failed(format!(
                        "boat: could not pass the input to the command: {}",
                        staged.stderr.trim()
                    )));
                }
            }
            command = with_stdin(&command, &path);
        }
        let secs = request.timeout.as_secs().saturating_add(EXEC_SLACK_SECS);
        let result = if secs <= MAX_SYNC_SECS {
            self.run_sync(id, &command, secs).await?
        } else {
            self.run_detached(id, &command, secs, request.output_limit)
                .await?
        };
        let (stdout, stdout_cut) = tail(result.stdout.into_bytes(), request.output_limit);
        let (stderr, stderr_cut) = tail(result.stderr.into_bytes(), request.output_limit);
        Ok(ExecOutput {
            exit_code: result.exit_code,
            stdout,
            stderr,
            truncated: stdout_cut
                || stderr_cut
                || result.stdout_truncated
                || result.stderr_truncated,
            timed_out: result.timed_out,
        })
    }

    async fn run_sync(
        &self,
        id: &str,
        command: &str,
        secs: u64,
    ) -> Result<CommandResult, ProviderError> {
        let body = json!({"command": command, "timeoutSeconds": secs.clamp(1, MAX_SYNC_SECS)});
        let timeout = Duration::from_secs(secs) + START_SLACK;
        let path = format!("/sandboxes/{id}/commands");
        let mut attempt = 0;
        loop {
            match self
                .send(Method::POST, &path, Some(&body), Some(timeout), &[])
                .await?
            {
                Answer::Ok(response) => {
                    return response.json().await.map_err(|error| failed(&error));
                }
                // Only refusals where the command provably did not run are retried.
                Answer::Refused(refusal) if refusal.retryable && attempt < RETRIES => {
                    attempt += 1;
                    tokio::time::sleep(refusal.retry_after.unwrap_or(POLL_EVERY)).await;
                }
                Answer::Refused(refusal) => return Err(refusal.into_error()),
            }
        }
    }

    /// Runs a command past boat's synchronous limit: starts it detached and follows its output
    /// until it ends, stopping it at the deadline.
    async fn run_detached(
        &self,
        id: &str,
        command: &str,
        secs: u64,
        output_limit: usize,
    ) -> Result<CommandResult, ProviderError> {
        let body = json!({"command": command, "detached": true});
        let started: CommandStarted = self
            .call(
                Method::POST,
                &format!("/sandboxes/{id}/commands"),
                Some(&body),
                Some(START_SLACK),
                &[],
            )
            .await?
            .json()
            .await
            .map_err(|error| failed(&error))?;
        let process = started.process_id;
        let follow = self.follow(id, process, output_limit);
        match tokio::time::timeout(Duration::from_secs(secs), follow).await {
            Ok(result) => result,
            Err(_elapsed) => {
                if let Err(error) = self
                    .call(
                        Method::DELETE,
                        &format!("/sandboxes/{id}/commands/{process}"),
                        None,
                        None,
                        &[],
                    )
                    .await
                {
                    tracing::debug!(%error, "could not stop a detached command");
                }
                Ok(CommandResult {
                    timed_out: true,
                    ..CommandResult::default()
                })
            }
        }
    }

    async fn follow(
        &self,
        id: &str,
        process: i64,
        output_limit: usize,
    ) -> Result<CommandResult, ProviderError> {
        let mut result = CommandResult::default();
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let (mut stdout_offset, mut stderr_offset) = (0_u64, 0_u64);
        loop {
            let path = format!(
                "/sandboxes/{id}/commands/{process}/stream?stdoutOffset={stdout_offset}&stderrOffset={stderr_offset}"
            );
            // The stream ends by itself after 10 minutes with a `reconnect` line.
            let response = self
                .call(Method::GET, &path, None, Some(Duration::from_mins(11)), &[])
                .await?;
            let mut lines = response.bytes_stream();
            let mut pending = Vec::new();
            let mut reconnect = false;
            while let Some(chunk) = lines.next().await {
                pending.extend_from_slice(&chunk.map_err(|error| failed(&error))?);
                while let Some(end) = pending.iter().position(|&byte| byte == b'\n') {
                    let line: Vec<u8> = pending.drain(..=end).collect();
                    let Ok(frame) = serde_json::from_slice::<AttachFrame>(&line) else {
                        continue;
                    };
                    match frame.kind.as_str() {
                        "stdout" => {
                            stdout.extend_from_slice(frame.data.as_bytes());
                            stdout_offset = frame.next_offset.unwrap_or(stdout_offset);
                            let (kept, cut) = tail(std::mem::take(&mut stdout), output_limit);
                            stdout = kept;
                            result.stdout_truncated |= cut;
                        }
                        "stderr" => {
                            stderr.extend_from_slice(frame.data.as_bytes());
                            stderr_offset = frame.next_offset.unwrap_or(stderr_offset);
                            let (kept, cut) = tail(std::mem::take(&mut stderr), output_limit);
                            stderr = kept;
                            result.stderr_truncated |= cut;
                        }
                        "exit" => {
                            result.exit_code = frame.exit_code;
                            result.stdout = String::from_utf8_lossy(&stdout).into_owned();
                            result.stderr = String::from_utf8_lossy(&stderr).into_owned();
                            return Ok(result);
                        }
                        "reconnect" => {
                            stdout_offset = frame.stdout_offset.unwrap_or(stdout_offset);
                            stderr_offset = frame.stderr_offset.unwrap_or(stderr_offset);
                            reconnect = true;
                        }
                        "error" => {
                            return Err(ProviderError::Failed(format!(
                                "boat: {}",
                                frame.message.as_deref().unwrap_or("the command was lost")
                            )));
                        }
                        _ => {}
                    }
                }
            }
            if !reconnect {
                return Err(ProviderError::Failed(
                    "boat closed the command's output stream early".into(),
                ));
            }
        }
    }

    /// Sends a request and fails on any refusal.
    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        timeout: Option<Duration>,
        headers: &[(&str, &str)],
    ) -> Result<reqwest::Response, ProviderError> {
        match self.send(method, path, body, timeout, headers).await? {
            Answer::Ok(response) => Ok(response),
            Answer::Refused(refusal) => Err(refusal.into_error()),
        }
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        timeout: Option<Duration>,
        headers: &[(&str, &str)],
    ) -> Result<Answer, ProviderError> {
        let token = self.token(None).await?;
        let mut response = self
            .request(method.clone(), path, body, timeout, headers, &token)
            .await?;
        // A sign-in's token can be refused before it expires (boat ended it, or it was renewed
        // elsewhere): renew it once and try again.
        if response.status() == StatusCode::UNAUTHORIZED
            && matches!(self.account, Some(BoatAccount::SignedIn { .. }))
        {
            let token = self.token(Some(&token)).await?;
            response = self
                .request(method, path, body, timeout, headers, &token)
                .await?;
        }
        if response.status().is_success() {
            return Ok(Answer::Ok(response));
        }
        let status = response.status();
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse().ok())
            .map(Duration::from_secs);
        let body: Value = response.json().await.unwrap_or(Value::Null);
        Ok(Answer::Refused(refusal(status, &body, retry_after)))
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        timeout: Option<Duration>,
        headers: &[(&str, &str)],
        token: &str,
    ) -> Result<reqwest::Response, ProviderError> {
        let mut request = self
            .boat
            .http
            .request(method, format!("{}{path}", self.boat.base_url))
            .bearer_auth(token)
            .timeout(timeout.unwrap_or(REQUEST_TIMEOUT));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        request.send().await.map_err(|error| {
            ProviderError::Unavailable(
                NAME,
                format!("could not reach boat: {}", without_url(&error)),
            )
        })
    }
}

fn refusal(status: StatusCode, body: &Value, retry_after: Option<Duration>) -> Refusal {
    let text = |pointer: &str| body.pointer(pointer).and_then(Value::as_str);
    let code = text("/code")
        .or_else(|| text("/error/code"))
        .unwrap_or("http_error")
        .to_owned();
    let message = text("/message")
        .or_else(|| text("/error/message"))
        .map_or_else(|| format!("HTTP {status}"), str::to_owned);
    let detail_retryable = body
        .pointer("/error/details/retryable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // Retry only what provably did not run: a box still starting, or one mounting its disk.
    let retryable = code == "sandbox_starting"
        || code == "boat_starting"
        || (detail_retryable
            && text("/error/details/message").or(Some(message.as_str()))
                == Some("sandbox_restoring"));
    Refusal {
        status,
        code,
        message,
        retryable,
        retry_after,
    }
}

fn box_state(state: &str) -> BoxState {
    match state {
        // Stopping, stopped, or failed: a resume brings it back.
        "archiving" | "archived" | "error" => BoxState::Asleep,
        "cancelled" => BoxState::Missing,
        // Starting or running.
        _ => BoxState::Awake,
    }
}

/// Quotes a word for a POSIX shell.
fn quote(word: &str) -> String {
    if !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@,+%".contains(c))
    {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The shell command that runs `argv` as root in `/root`, as on the Docker provider.
fn as_root(argv: &[String]) -> String {
    let mut words = vec![
        "sudo".to_owned(),
        "-n".to_owned(),
        "-H".to_owned(),
        "--".to_owned(),
        "sh".to_owned(),
        "-c".to_owned(),
        r#"cd /root 2>/dev/null || cd; exec "$@""#.to_owned(),
        "sh".to_owned(),
    ];
    words.extend(argv.iter().cloned());
    words
        .iter()
        .map(|word| quote(word))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The commands that write `input` to `path`, a chunk each.
fn stage_stdin(path: &str, input: &[u8]) -> Vec<String> {
    let path = quote(path);
    let mut commands = vec![format!("umask 077 && : > {path}")];
    for chunk in input.chunks(STDIN_CHUNK) {
        commands.push(format!(
            "printf %s {} | base64 -d >> {path}",
            STANDARD.encode(chunk)
        ));
    }
    commands
}

/// `command` reading `path` as its standard input, which is removed afterwards.
fn with_stdin(command: &str, path: &str) -> String {
    let path = quote(path);
    format!("{command} < {path}; status=$?; rm -f -- {path}; exit $status")
}

/// Keeps the last `limit` bytes. True when bytes were dropped.
fn tail(mut bytes: Vec<u8>, limit: usize) -> (Vec<u8>, bool) {
    if bytes.len() > limit {
        bytes.drain(..bytes.len() - limit);
        return (bytes, true);
    }
    (bytes, false)
}

fn failed(error: &reqwest::Error) -> ProviderError {
    ProviderError::Failed(format!("boat: {}", without_url(error)))
}

/// reqwest's message without the URL, which holds nothing secret but is noise in the UI.
fn without_url(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    if let Some(url) = error.url() {
        text = text.replace(&format!(" ({url})"), "");
        text = text.replace(url.as_str(), "boat");
    }
    text
}

fn reason(error: &ProviderError) -> String {
    match error {
        ProviderError::Unavailable(_, reason) | ProviderError::Failed(reason) => reason.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_words_for_the_shell() {
        assert_eq!(quote("plain-word_1.txt"), "plain-word_1.txt");
        assert_eq!(quote(""), "''");
        assert_eq!(quote("it's $(rm -rf /)"), r"'it'\''s $(rm -rf /)'");
    }

    #[test]
    fn runs_as_root_in_root() {
        let command = as_root(&["head".into(), "-c".into(), "10".into(), "a b".into()]);
        assert_eq!(
            command,
            r#"sudo -n -H -- sh -c 'cd /root 2>/dev/null || cd; exec "$@"' sh head -c 10 'a b'"#
        );
    }

    #[test]
    fn stages_stdin_in_chunks() {
        let input = vec![b'x'; STDIN_CHUNK + 1];
        let commands = stage_stdin("/tmp/in", &input);
        assert_eq!(commands.len(), 3, "create, then two chunks");
        assert_eq!(commands[0], "umask 077 && : > /tmp/in");
        assert!(commands[2].starts_with("printf %s eA== | base64 -d >> /tmp/in"));
        assert_eq!(
            stage_stdin("/tmp/in", b"").len(),
            1,
            "empty input is an empty file"
        );
        assert_eq!(
            with_stdin("cat", "/tmp/in"),
            "cat < /tmp/in; status=$?; rm -f -- /tmp/in; exit $status"
        );
    }

    #[test]
    fn maps_states() {
        assert_eq!(box_state("ready"), BoxState::Awake);
        assert_eq!(box_state("provisioning"), BoxState::Awake);
        assert_eq!(box_state("archiving"), BoxState::Asleep);
        assert_eq!(box_state("error"), BoxState::Asleep);
        assert_eq!(box_state("cancelled"), BoxState::Missing);
    }

    #[test]
    fn reads_refusals() {
        let body = json!({
            "ok": false, "code": "sandbox_direct_failed", "message": "sandbox_restoring",
            "error": {"code": "sandbox_direct_failed", "details": {"retryable": true, "message": "sandbox_restoring"}}
        });
        let refusal = refusal(StatusCode::BAD_GATEWAY, &body, None);
        assert!(refusal.retryable);
        let body = json!({"code": "sandbox_direct_failed", "message": "boom", "error": {"details": {"retryable": true}}});
        assert!(
            !super::refusal(StatusCode::BAD_GATEWAY, &body, None).retryable,
            "may have run"
        );
        let unauthorized = super::refusal(StatusCode::UNAUTHORIZED, &Value::Null, None);
        assert!(matches!(
            unauthorized.into_error(),
            ProviderError::Unavailable(..)
        ));
    }
}
