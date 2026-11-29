//! A pi process in RPC mode: JSONL commands on stdin, responses and events on stdout.
//!
//! Responses are matched to commands by `id`. Everything else on stdout is a session event and goes
//! to every subscriber. stderr is diagnostics only and is logged, never parsed.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

/// Variables passed through from the server's environment. Everything else is dropped so agents
/// never see the database URL or other server secrets.
const INHERITED_ENV: &[&str] = &["PATH", "LANG", "LC_ALL", "TZ", "TMPDIR"];

/// How many events a slow subscriber may fall behind before it starts missing them.
const EVENT_BUFFER: usize = 1024;

/// How many stderr lines to keep for error messages.
const STDERR_TAIL: usize = 20;

/// Extension UI methods that block pi until the client answers with
/// [`PiProcess::answer_dialog`].
pub const DIALOG_METHODS: &[&str] = &["select", "confirm", "input", "editor"];

/// How to start one pi process.
#[derive(Debug, Clone)]
pub struct SpawnOptions {
    /// A label for logs, usually the agent id.
    pub name: String,
    /// The working directory: the files the agent works on.
    pub workdir: PathBuf,
    /// `HOME` for the process. pi keeps settings and credentials in `<home>/.pi/agent`.
    pub home: PathBuf,
    /// Where sessions are stored. `None` runs with `--no-session`.
    pub session_dir: Option<PathBuf>,
    /// Extra command-line flags, such as `--model` or `--tools`.
    pub args: Vec<String>,
    /// Extra environment, such as provider API keys. Applied after the defaults.
    pub env: Vec<(String, String)>,
}

#[derive(Debug, thiserror::Error)]
pub enum RpcError {
    #[error("could not start pi: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("pi exited")]
    Closed,
    #[error("pi rejected {command}: {message}")]
    Rejected { command: String, message: String },
    /// A command Tuttofare could not encode: a bug here, not in pi.
    #[error("not a pi command: {0}")]
    InvalidCommand(String),
}

/// One stdout record that is not a command response: a session event or an extension UI request.
#[derive(Debug, Clone)]
pub struct Event(pub Value);

impl Event {
    /// The record's `type`, such as `message_update` or `agent_settled`.
    #[must_use]
    pub fn kind(&self) -> &str {
        self.0.get("type").and_then(Value::as_str).unwrap_or("")
    }
}

/// What pi did with a prompt. Only `Started` and `Queued` lead to a later `agent_settled`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    Started,
    Queued,
    Handled,
}

/// When a message sent during a run reaches the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Streaming {
    /// After the current step's tool calls, before the model's next call.
    Steer,
    /// After the run settles.
    FollowUp,
}

type Pending = Arc<Mutex<HashMap<String, oneshot::Sender<Value>>>>;
type StderrTail = Arc<Mutex<VecDeque<String>>>;

/// A running pi process. Dropping it kills the process; call [`PiProcess::shutdown`] to stop it
/// cleanly.
pub struct PiProcess {
    name: String,
    commands: Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>,
    pending: Pending,
    events: broadcast::Sender<Event>,
    running: watch::Receiver<bool>,
    child: tokio::sync::Mutex<Child>,
    next_id: AtomicU64,
    stderr: StderrTail,
}

impl std::fmt::Debug for PiProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PiProcess")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl PiProcess {
    /// # Errors
    ///
    /// When the process cannot be started.
    pub fn spawn(binary: &std::path::Path, options: SpawnOptions) -> Result<Self, RpcError> {
        let mut command = Command::new(binary);
        command
            .arg("--mode")
            .arg("rpc")
            .args(options.session_dir.as_ref().map_or_else(
                || vec![OsString::from("--no-session")],
                |dir| vec![OsString::from("--session-dir"), dir.into()],
            ))
            .args(&options.args)
            .current_dir(&options.workdir)
            .env_clear()
            .envs(
                INHERITED_ENV
                    .iter()
                    .filter_map(|key| Some((key, std::env::var_os(key)?))),
            )
            .env("HOME", &options.home)
            .env(
                "PI_CODING_AGENT_DIR",
                options.home.join(".pi").join("agent"),
            )
            // The version is pinned by tuttofare; pi must not update itself or phone home.
            .env("PI_OFFLINE", "1")
            .env("PI_TELEMETRY", "0")
            .envs(options.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Own process group: a Ctrl-C in the server's terminal reaches the server, which then
        // shuts agents down in order, instead of hitting every pi at once.
        #[cfg(unix)]
        command.process_group(0);

        let mut child = command.spawn().map_err(RpcError::Spawn)?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(RpcError::Spawn(std::io::Error::other(
                "pi's standard streams are not piped",
            )));
        };

        let (commands, queue) = mpsc::unbounded_channel();
        let pending = Pending::default();
        let (events, _) = broadcast::channel(EVENT_BUFFER);
        let (running_tx, running) = watch::channel(true);

        tokio::spawn(write_commands(stdin, queue));
        tokio::spawn(read_records(
            stdout,
            Records {
                pending: Arc::clone(&pending),
                events: events.clone(),
                running: running_tx,
                name: options.name.clone(),
            },
        ));
        let tail = StderrTail::default();
        let name = options.name.clone();
        let stderr_tail = Arc::clone(&tail);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(agent = %name, "pi: {line}");
                let mut tail = lock(&stderr_tail);
                if tail.len() == STDERR_TAIL {
                    tail.pop_front();
                }
                tail.push_back(line);
            }
        });

        Ok(Self {
            name: options.name,
            commands: Mutex::new(Some(commands)),
            pending,
            events,
            running,
            child: tokio::sync::Mutex::new(child),
            next_id: AtomicU64::new(1),
            stderr: tail,
        })
    }

    /// Events from now on. Subscribe before sending a prompt so a fast run is not missed.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    /// Sends a command and returns its response's `data` (`null` when it has none).
    ///
    /// # Errors
    ///
    /// When `command` is not a JSON object, pi rejects it, or pi exits first.
    pub async fn request(&self, mut command: Value) -> Result<Value, RpcError> {
        let id = format!("c{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let Some(fields) = command.as_object_mut() else {
            return Err(RpcError::InvalidCommand(command.to_string()));
        };
        fields.insert("id".into(), Value::String(id.clone()));
        let command_name = fields
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let line = encode(fields)?;

        let (reply, response) = oneshot::channel();
        lock(&self.pending).insert(id.clone(), reply);
        let sent = lock(&self.commands)
            .as_ref()
            .is_some_and(|commands| commands.send(line).is_ok());
        if !sent || !*self.running.borrow() {
            lock(&self.pending).remove(&id);
            return Err(RpcError::Closed);
        }

        // The reply is dropped only when pi exits first.
        let Ok(mut response) = response.await else {
            return Err(RpcError::Closed);
        };
        if response.get("success").and_then(Value::as_bool) == Some(true) {
            Ok(response.get_mut("data").map_or_default(Value::take))
        } else {
            Err(RpcError::Rejected {
                command: command_name,
                message: response
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
                    .to_owned(),
            })
        }
    }

    /// Sends a user message. While a run is active it is queued as a follow-up.
    ///
    /// # Errors
    ///
    /// When pi rejects the message or exits first.
    pub async fn prompt(&self, message: &str) -> Result<Disposition, RpcError> {
        self.prompt_as(message, Streaming::FollowUp).await
    }

    /// Sends a user message, queued as `streaming` says while a run is active.
    ///
    /// # Errors
    ///
    /// When pi rejects the message or exits first.
    pub async fn prompt_as(
        &self,
        message: &str,
        streaming: Streaming,
    ) -> Result<Disposition, RpcError> {
        self.prompt_with_images(message, &[], streaming).await
    }

    /// [`Self::prompt_as`] with images (pi's `ImageContent`: `type`, `data` in base64, `mimeType`).
    ///
    /// # Errors
    ///
    /// When pi rejects the message or exits first.
    pub async fn prompt_with_images(
        &self,
        message: &str,
        images: &[Value],
        streaming: Streaming,
    ) -> Result<Disposition, RpcError> {
        let behavior = match streaming {
            Streaming::Steer => "steer",
            Streaming::FollowUp => "followUp",
        };
        let mut request =
            json!({"type": "prompt", "message": message, "streamingBehavior": behavior});
        if !images.is_empty()
            && let Some(fields) = request.as_object_mut()
        {
            fields.insert("images".to_owned(), Value::Array(images.to_vec()));
        }
        let data = self.request(request).await?;
        Ok(match data.get("disposition").and_then(Value::as_str) {
            Some("handled") => Disposition::Handled,
            Some("queued") => Disposition::Queued,
            _ => Disposition::Started,
        })
    }

    /// Answers an `extension_ui_request` dialog. `answer` holds `value`, `confirmed` or
    /// `cancelled`, as pi's `extension_ui_response` expects. pi sends nothing back.
    ///
    /// # Errors
    ///
    /// When pi is not running.
    pub fn answer_dialog(
        &self,
        id: &str,
        answer: serde_json::Map<String, Value>,
    ) -> Result<(), RpcError> {
        let mut response = answer;
        response.insert("type".into(), "extension_ui_response".into());
        response.insert("id".into(), id.into());
        let line = encode(&response)?;
        let sent = lock(&self.commands)
            .as_ref()
            .is_some_and(|commands| commands.send(line).is_ok());
        if sent && self.is_running() {
            Ok(())
        } else {
            Err(RpcError::Closed)
        }
    }

    /// The last lines pi wrote to stderr, oldest first. Useful when it exits unexpectedly.
    #[must_use]
    pub fn stderr_tail(&self) -> Vec<String> {
        lock(&self.stderr).iter().cloned().collect()
    }

    /// Whether the process is still running (its stdout is open).
    #[must_use]
    pub fn is_running(&self) -> bool {
        *self.running.borrow()
    }

    /// Resolves once the process has exited.
    pub async fn exited(&self) {
        let mut running = self.running.clone();
        // An error means the reader ended without saying so; pi is gone either way.
        if let Err(error) = running.wait_for(|running| !running).await {
            tracing::debug!(agent = %self.name, %error, "pi's reader ended");
        }
    }

    /// Closes stdin so pi finishes pending work and exits, killing it after `grace`. Once it
    /// returns, [`Self::is_running`] is false, unless something pi started still holds its stdout
    /// after another `grace`.
    ///
    /// # Errors
    ///
    /// When the process cannot be waited for or killed.
    pub async fn shutdown(&self, grace: Duration) -> std::io::Result<ExitStatus> {
        lock(&self.commands).take();
        let mut child = self.child.lock().await;
        let status = if let Ok(status) = tokio::time::timeout(grace, child.wait()).await {
            status?
        } else {
            tracing::warn!(agent = %self.name, "pi did not exit in time; killing it");
            child.kill().await?;
            child.wait().await?
        };
        // The process is gone, but the reader clears `running` only when it reaches the end of
        // stdout, which can come a moment later.
        if tokio::time::timeout(grace, self.exited()).await.is_err() {
            tracing::warn!(agent = %self.name, "pi exited but its stdout is still open");
        }
        Ok(status)
    }
}

/// One JSONL record for pi's stdin.
fn encode(record: &serde_json::Map<String, Value>) -> Result<Vec<u8>, RpcError> {
    let mut line =
        serde_json::to_vec(record).map_err(|error| RpcError::InvalidCommand(error.to_string()))?;
    line.push(b'\n');
    Ok(line)
}

async fn write_commands(mut stdin: ChildStdin, mut queue: mpsc::UnboundedReceiver<Vec<u8>>) {
    while let Some(line) = queue.recv().await {
        if stdin.write_all(&line).await.is_err() || stdin.flush().await.is_err() {
            return;
        }
    }
    // The sender was dropped: closing stdin asks pi to shut down.
}

struct Records {
    pending: Pending,
    events: broadcast::Sender<Event>,
    running: watch::Sender<bool>,
    name: String,
}

async fn read_records(stdout: ChildStdout, records: Records) {
    let Records {
        pending,
        events,
        running,
        name,
    } = records;
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        // Split on LF only: JSON strings may contain U+2028/U+2029.
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let record = line.strip_suffix(b"\n").unwrap_or(&line);
        let record = record.strip_suffix(b"\r").unwrap_or(record);
        if record.is_empty() {
            continue;
        }
        let record: Value = match serde_json::from_slice(record) {
            Ok(record) => record,
            Err(error) => {
                tracing::warn!(agent = %name, %error, "pi wrote a record that is not JSON");
                continue;
            }
        };
        let is_response = record.get("type").and_then(Value::as_str) == Some("response");
        if is_response
            && let Some(id) = record.get("id").and_then(Value::as_str)
            && let Some(reply) = lock(&pending).remove(id)
        {
            if reply.send(record).is_err() {
                tracing::debug!(agent = %name, "a request was dropped before pi answered");
            }
            continue;
        }
        if is_response {
            tracing::warn!(agent = %name, ?record, "pi sent a response nobody asked for");
            continue;
        }
        if events.send(Event(record)).is_err() {
            tracing::trace!(agent = %name, "no subscribers: nobody is watching this agent");
        }
    }
    // Fails only when the process handle is already gone, and then nobody is waiting.
    if running.send(false).is_err() {
        tracing::trace!(agent = %name, "pi exited after its handle was dropped");
    }
    // Fail every request still waiting for an answer.
    lock(&pending).clear();
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use super::*;

    /// A stand-in for pi that speaks just enough of the protocol. Keys are serialized in sorted
    /// order, so `"type"` comes after `"message"` and `"id"`.
    const FAKE_PI: &str = r#"#!/bin/sh
echo "fake pi starting" >&2
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  type=$(printf '%s' "$line" | sed -n 's/.*"type":"\([^"]*\)".*/\1/p')
  case "$type" in
    prompt)
      printf '{"id":"%s","type":"response","command":"prompt","success":true,"data":{"disposition":"started"}}\n' "$id"
      printf '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"hi\342\200\250there"}}\n'
      printf '{"type":"agent_settled"}\n'
      ;;
    dialog)
      printf '{"type":"extension_ui_request","id":"ui-1","method":"confirm","title":"Sure?"}\n'
      IFS= read -r reply
      printf '{"id":"%s","type":"response","command":"dialog","success":true,"data":{"reply":%s}}\n' "$id" "$reply"
      ;;
    env)
      printf '{"id":"%s","type":"response","command":"env","success":true,"data":{"home":"%s","agentDir":"%s","secret":"%s","args":"%s"}}\n' \
        "$id" "$HOME" "$PI_CODING_AGENT_DIR" "${CARGO_MANIFEST_DIR:-}" "$ARGS"
      ;;
    *)
      printf '{"id":"%s","type":"response","command":"%s","success":false,"error":"unknown command"}\n' "$id" "$type"
      ;;
  esac
done
"#;

    fn fake_pi(dir: &Path) -> PathBuf {
        let path = dir.join("pi");
        // Record the arguments in the environment so the `env` command can report them.
        let script = FAKE_PI.replacen("#!/bin/sh\n", "#!/bin/sh\nARGS=\"$*\"\n", 1);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn options(dir: &Path) -> SpawnOptions {
        SpawnOptions {
            name: "test".into(),
            workdir: dir.to_owned(),
            home: dir.join("home"),
            session_dir: None,
            args: vec!["--model".into(), "test/model".into()],
            env: vec![("EXTRA".into(), "1".into())],
        }
    }

    #[tokio::test]
    async fn prompts_and_streams_events() {
        let dir = tempfile::tempdir().unwrap();
        let pi = PiProcess::spawn(&fake_pi(dir.path()), options(dir.path())).unwrap();
        let mut events = pi.subscribe();

        assert_eq!(pi.prompt("hello").await.unwrap(), Disposition::Started);
        let update = events.recv().await.unwrap();
        assert_eq!(update.kind(), "message_update");
        // A U+2028 inside a string does not split the record.
        assert_eq!(
            update.0["assistantMessageEvent"]["delta"],
            "hi\u{2028}there"
        );
        assert_eq!(events.recv().await.unwrap().kind(), "agent_settled");

        assert!(pi.shutdown(Duration::from_secs(5)).await.unwrap().success());
        assert!(!pi.is_running());
    }

    #[tokio::test]
    async fn isolates_the_environment() {
        let dir = tempfile::tempdir().unwrap();
        // Cargo sets this for test runs; pi must not inherit it.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        let pi = PiProcess::spawn(&fake_pi(dir.path()), options(dir.path())).unwrap();
        let data = pi.request(json!({"type": "env"})).await.unwrap();
        let home = dir.path().join("home");
        assert_eq!(data["home"], home.display().to_string());
        assert_eq!(
            data["agentDir"],
            home.join(".pi/agent").display().to_string()
        );
        assert_eq!(data["secret"], "");
        assert_eq!(data["args"], "--mode rpc --no-session --model test/model");
        pi.shutdown(Duration::from_secs(5)).await.unwrap();
    }

    #[tokio::test]
    async fn answers_dialogs_and_keeps_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let pi = Arc::new(PiProcess::spawn(&fake_pi(dir.path()), options(dir.path())).unwrap());
        let mut events = pi.subscribe();
        let request = tokio::spawn({
            let pi = Arc::clone(&pi);
            async move { pi.request(json!({"type": "dialog"})).await }
        });
        // The dialog reaches subscribers and waits for an answer.
        let dialog = events.recv().await.unwrap();
        assert_eq!(dialog.kind(), "extension_ui_request");
        assert_eq!(dialog.0["id"], "ui-1");
        let answer = json!({"confirmed": true});
        pi.answer_dialog("ui-1", answer.as_object().unwrap().clone())
            .unwrap();
        let data = request.await.unwrap().unwrap();
        assert_eq!(
            data["reply"],
            json!({"type": "extension_ui_response", "id": "ui-1", "confirmed": true})
        );
        pi.shutdown(Duration::from_secs(5)).await.unwrap();
        assert_eq!(pi.stderr_tail(), vec!["fake pi starting"]);
    }

    #[tokio::test]
    async fn reports_rejected_commands() {
        let dir = tempfile::tempdir().unwrap();
        let pi = PiProcess::spawn(&fake_pi(dir.path()), options(dir.path())).unwrap();
        let error = pi.request(json!({"type": "bogus"})).await.unwrap_err();
        assert!(
            matches!(&error, RpcError::Rejected { command, message } if command == "bogus" && message == "unknown command"),
            "{error:?}"
        );
        pi.shutdown(Duration::from_secs(5)).await.unwrap();
    }

    #[tokio::test]
    async fn fails_requests_after_exit() {
        let dir = tempfile::tempdir().unwrap();
        let pi = PiProcess::spawn(&fake_pi(dir.path()), options(dir.path())).unwrap();
        pi.shutdown(Duration::from_secs(5)).await.unwrap();
        pi.exited().await;
        assert!(matches!(
            pi.request(json!({"type": "get_state"})).await,
            Err(RpcError::Closed)
        ));
    }
}
