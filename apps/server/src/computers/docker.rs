//! The Docker provider: each computer is a container that sleeps with `docker stop` and wakes with
//! `docker start`. Its root filesystem survives sleep; `/root` is a named volume, so the agent's
//! home also survives the container being recreated.
//!
//! The default image, `tuttofare-desktop`, is built by Tuttofare itself from `desktop/` on first use:
//! a desktop people can watch and control (see [`Docker::attach`]). Other images work too, without a
//! screen.
//!
//! Talks to the engine through the `docker` command (`TUTTOFARE_DOCKER_BIN`), so contexts,
//! `DOCKER_HOST`, Docker Desktop, colima and podman's `docker` all work as configured for
//! the server's user.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::{Output, Stdio};
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use super::provider::{
    Attached, BoxSpec, BoxState, ComputerProviderInfo, ComputerProviderKind, Connection,
    ExecOutput, ExecRequest, ProviderError, ScreenKind,
};

/// The image name that means "Tuttofare's own desktop image", built from [`DESKTOP_FILES`].
pub(crate) const DESKTOP_IMAGE: &str = "tuttofare-desktop";
/// The build context of the desktop image: path, contents and mode.
const DESKTOP_FILES: [(&str, &str, u32); 5] = [
    ("Dockerfile", include_str!("desktop/Dockerfile"), 0o644),
    ("drive.mjs", include_str!("desktop/drive.mjs"), 0o644),
    ("record.mjs", include_str!("desktop/record.mjs"), 0o644),
    (
        "tuttofare-desktop",
        include_str!("desktop/tuttofare-desktop"),
        0o755,
    ),
    (
        "tuttofare-screen",
        include_str!("desktop/tuttofare-screen"),
        0o755,
    ),
];
/// Building the desktop image downloads a few hundred megabytes of packages.
const BUILD_TIMEOUT: Duration = Duration::from_mins(30);

const NAME: &str = "Docker";
const CONTAINER_PREFIX: &str = "tuttofare-computer-";
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Creating may pull the image first.
const CREATE_TIMEOUT: Duration = Duration::from_mins(10);
const LIFECYCLE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long `docker stop` lets the box shut down before killing it.
const STOP_GRACE_SECS: &str = "10";
/// Extra time the host waits past an exec's own deadline before killing the `docker` client.
const EXEC_SLACK: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub(crate) struct Docker {
    bin: PathBuf,
    image: String,
    /// Held while the desktop image is built, so concurrent wakes build it once.
    build: Arc<tokio::sync::Mutex<()>>,
}

impl Docker {
    #[must_use]
    pub(crate) fn new(bin: PathBuf, image: String) -> Self {
        Self {
            bin,
            image,
            build: Arc::default(),
        }
    }

    /// The tag of the desktop image these files build: their hash, so a change makes a new one.
    fn desktop_tag() -> String {
        let mut hash = Sha256::new();
        for (path, contents, mode) in DESKTOP_FILES {
            hash.update(path.as_bytes());
            hash.update(mode.to_le_bytes());
            hash.update(contents.as_bytes());
        }
        let hex = hash
            .finalize()
            .iter()
            .take(6)
            .fold(String::new(), |mut hex, byte| {
                write!(hex, "{byte:02x}").unwrap_or_default();
                hex
            });
        format!("{DESKTOP_IMAGE}:{hex}")
    }

    /// The image to create a container from: `image` itself, or the desktop image, built first
    /// when this engine does not have it yet.
    pub(crate) async fn prepare(&self, image: &str) -> Result<String, ProviderError> {
        if image != DESKTOP_IMAGE {
            return Ok(image.to_owned());
        }
        let tag = Self::desktop_tag();
        let _build = self.build.lock().await;
        let present = self
            .cli(&["image", "inspect", &tag], LIFECYCLE_TIMEOUT)
            .await?;
        if present.status.success() {
            return Ok(tag);
        }
        tracing::info!(%tag, "building the desktop image; the first time takes a few minutes");
        let output = self
            .cli_with_input(
                &["build", "--tag", &tag, "-"],
                desktop_context()?,
                BUILD_TIMEOUT,
            )
            .await?;
        if !output.status.success() {
            return Err(ProviderError::Failed(format!(
                "could not build the desktop image: {}",
                failure(&output)
            )));
        }
        tracing::info!(%tag, "desktop image ready");
        Ok(tag)
    }

    pub(crate) fn default_image(&self) -> &str {
        &self.image
    }

    pub(crate) fn container_name(computer_id: &str) -> String {
        format!("{CONTAINER_PREFIX}{computer_id}")
    }

    fn volume_name(container: &str) -> String {
        format!("{container}-home")
    }

    pub(crate) async fn info(&self) -> ComputerProviderInfo {
        let probe = self
            .cli(
                &["version", "--format", "{{.Server.Version}}"],
                PROBE_TIMEOUT,
            )
            .await;
        let (available, detail) = match probe {
            Ok(output) if output.status.success() => (
                true,
                Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
                    .filter(|version| !version.is_empty()),
            ),
            Ok(output) => (false, Some(failure(&output))),
            Err(error) => (false, Some(error.to_string())),
        };
        ComputerProviderInfo {
            kind: ComputerProviderKind::Docker,
            name: NAME.to_owned(),
            default_image: self.image.clone(),
            image_hint: format!(
                "{DESKTOP_IMAGE} has a screen you can watch and control. Other images, such as \
                 ubuntu:24.04, have only a terminal."
            ),
            screen: ScreenKind::Vnc,
            connection: Connection::NotNeeded,
            sign_in: false,
            default: false,
            available,
            detail,
        }
    }

    pub(crate) async fn state(&self, container: &str) -> Result<BoxState, ProviderError> {
        let output = self
            .cli(
                &[
                    "inspect",
                    "--type",
                    "container",
                    "--format",
                    "{{.State.Running}}",
                    container,
                ],
                LIFECYCLE_TIMEOUT,
            )
            .await?;
        if !output.status.success() {
            return if is_missing(&output) {
                Ok(BoxState::Missing)
            } else {
                Err(ProviderError::Failed(failure(&output)))
            };
        }
        Ok(
            if String::from_utf8_lossy(&output.stdout).trim() == "true" {
                BoxState::Awake
            } else {
                BoxState::Asleep
            },
        )
    }

    pub(crate) async fn create(&self, spec: &BoxSpec) -> Result<String, ProviderError> {
        let container = Self::container_name(&spec.computer_id);
        let mount = format!(
            "type=volume,src={},dst=/root",
            Self::volume_name(&container)
        );
        let computer_label = format!("tuttofare.computer={}", spec.computer_id);
        let agent_label = format!("tuttofare.agent={}", spec.agent_id);
        let image = self.prepare(&spec.image).await?;
        let desktop = image.starts_with(&format!("{DESKTOP_IMAGE}:"));
        let mut args = vec![
            "create",
            "--name",
            &container,
            "--hostname",
            "computer",
            "--label",
            &computer_label,
            "--label",
            &agent_label,
            // Reaps the zombies of whatever the agent starts in the background.
            "--init",
            "--mount",
            &mount,
            "--workdir",
            "/root",
        ];
        if desktop {
            // Browsers need more shared memory than Docker's default 64 MiB.
            args.extend(["--shm-size", "1g", "--", &image]);
        } else {
            // Any image: keep it running with nothing to do.
            args.extend(["--", &image, "sleep", "infinity"]);
        }
        self.check(&args, CREATE_TIMEOUT).await?;
        Ok(container)
    }

    pub(crate) async fn start(&self, container: &str) -> Result<(), ProviderError> {
        self.check(&["start", container], LIFECYCLE_TIMEOUT).await
    }

    pub(crate) async fn stop(&self, container: &str) -> Result<(), ProviderError> {
        self.check(
            &["stop", "--time", STOP_GRACE_SECS, container],
            LIFECYCLE_TIMEOUT,
        )
        .await
    }

    pub(crate) async fn remove(&self, container: &str) -> Result<(), ProviderError> {
        for args in [
            ["rm", "--force", container],
            ["volume", "rm", &Self::volume_name(container)],
        ] {
            let output = self.cli(&args, LIFECYCLE_TIMEOUT).await?;
            if !output.status.success() && !is_missing(&output) {
                return Err(ProviderError::Failed(failure(&output)));
            }
        }
        Ok(())
    }

    pub(crate) async fn exec(
        &self,
        container: &str,
        request: ExecRequest,
    ) -> Result<ExecOutput, ProviderError> {
        let mut command = Command::new(&self.bin);
        command.arg("exec");
        if request.stdin.is_some() {
            command.arg("--interactive");
        }
        command
            .arg(container)
            .args(&request.argv)
            .stdin(if request.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|e| spawn_error(&e))?;
        if let (Some(input), Some(mut stdin)) = (request.stdin, child.stdin.take()) {
            // Written alongside reading the output, so a program that answers before it has
            // read everything cannot deadlock the pipe.
            tokio::spawn(async move {
                if let Err(error) = stdin.write_all(&input).await {
                    tracing::debug!(%error, "the program stopped reading its input");
                }
            });
        }
        let limit = request.output_limit;
        let stdout = child
            .stdout
            .take()
            .map(|out| tokio::spawn(tail(out, limit)));
        let stderr = child
            .stderr
            .take()
            .map(|err| tokio::spawn(tail(err, limit)));
        let waited = tokio::time::timeout(request.timeout + EXEC_SLACK, child.wait()).await;
        let (status, timed_out) = if let Ok(status) = waited {
            (Some(status.map_err(|e| spawn_error(&e))?), false)
        } else {
            if let Err(error) = child.kill().await {
                tracing::debug!(%error, "could not kill docker exec");
            }
            (None, true)
        };
        let collect = async |task: Option<tokio::task::JoinHandle<(Vec<u8>, bool)>>| match task {
            Some(task) => task.await.unwrap_or_default(),
            None => (Vec::new(), false),
        };
        let (stdout, stdout_cut) = collect(stdout).await;
        let (stderr, stderr_cut) = collect(stderr).await;
        // `docker exec` itself fails with 125 to 127 when it could not run the program at all,
        // for example because the container is not running.
        if let Some(status) = status
            && status.code() == Some(125)
        {
            return Err(ProviderError::Failed(last_line(&stderr)));
        }
        Ok(ExecOutput {
            exit_code: status.and_then(|status| status.code()),
            stdout,
            stderr,
            truncated: stdout_cut || stderr_cut,
            timed_out,
        })
    }

    /// Starts `argv` in the container with its standard input and output connected to the
    /// returned streams, until they are dropped.
    pub(crate) fn attach(
        &self,
        container: &str,
        argv: &[String],
    ) -> Result<Attached, ProviderError> {
        let mut child = Command::new(&self.bin)
            .arg("exec")
            .arg("--interactive")
            .arg(container)
            .args(argv)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| spawn_error(&e))?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(ProviderError::Failed("docker exec has no pipes".into()));
        };
        Ok(Attached {
            input: Box::new(input),
            output: Box::new(output),
            guard: Box::new(child),
        })
    }

    /// Runs a lifecycle command and turns a failure into an error with docker's own message.
    async fn check(&self, args: &[&str], timeout: Duration) -> Result<(), ProviderError> {
        let output = self.cli(args, timeout).await?;
        if output.status.success() {
            Ok(())
        } else {
            Err(ProviderError::Failed(failure(&output)))
        }
    }

    async fn cli_with_input(
        &self,
        args: &[&str],
        input: Vec<u8>,
        timeout: Duration,
    ) -> Result<Output, ProviderError> {
        let mut child = Command::new(&self.bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| spawn_error(&e))?;
        if let Some(mut stdin) = child.stdin.take() {
            tokio::spawn(async move {
                if let Err(error) = stdin.write_all(&input).await {
                    tracing::debug!(%error, "docker stopped reading its input");
                }
            });
        }
        tokio::time::timeout(timeout, child.wait_with_output())
            .await
            .map_or_else(
                |_| {
                    Err(ProviderError::Failed(format!(
                        "docker {} did not finish within {}s",
                        args.first().unwrap_or(&""),
                        timeout.as_secs()
                    )))
                },
                |output| output.map_err(|e| spawn_error(&e)),
            )
    }

    async fn cli(&self, args: &[&str], timeout: Duration) -> Result<Output, ProviderError> {
        let mut command = Command::new(&self.bin);
        command.args(args).stdin(Stdio::null()).kill_on_drop(true);
        tokio::time::timeout(timeout, command.output())
            .await
            .map_or_else(
                |_| {
                    Err(ProviderError::Failed(format!(
                        "docker {} did not finish within {}s",
                        args.first().unwrap_or(&""),
                        timeout.as_secs()
                    )))
                },
                |output| output.map_err(|e| spawn_error(&e)),
            )
    }
}

/// The desktop image's build context, as the tar archive `docker build -` reads.
fn desktop_context() -> Result<Vec<u8>, ProviderError> {
    let mut archive = tar::Builder::new(Vec::new());
    for (path, contents, mode) in DESKTOP_FILES {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len().try_into().unwrap_or(u64::MAX));
        header.set_mode(mode);
        header.set_cksum();
        archive
            .append_data(&mut header, path, contents.as_bytes())
            .map_err(|error| ProviderError::Failed(error.to_string()))?;
    }
    archive
        .into_inner()
        .map_err(|error| ProviderError::Failed(error.to_string()))
}

fn spawn_error(error: &std::io::Error) -> ProviderError {
    if error.kind() == std::io::ErrorKind::NotFound {
        ProviderError::Unavailable(NAME, "the docker command was not found".into())
    } else {
        ProviderError::Unavailable(NAME, error.to_string())
    }
}

fn is_missing(output: &Output) -> bool {
    String::from_utf8_lossy(&output.stderr)
        .to_lowercase()
        .contains("no such")
}

fn failure(output: &Output) -> String {
    let message = last_line(&output.stderr);
    if message.is_empty() {
        format!("docker failed ({})", output.status)
    } else {
        message
    }
}

/// The last line of a program's error output, which usually says what went wrong.
fn last_line(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .chars()
        .take(500)
        .collect()
}

/// Reads a stream to its end and keeps its last `limit` bytes. True when bytes were dropped.
async fn tail(mut reader: impl AsyncRead + Unpin, limit: usize) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut dropped = false;
    let mut chunk = vec![0; 16 * 1024];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                kept.extend_from_slice(chunk.get(..read).unwrap_or_default());
                // Trim in batches, not on every read.
                if kept.len() > limit.saturating_mul(2) {
                    kept.drain(..kept.len() - limit);
                    dropped = true;
                }
            }
        }
    }
    if kept.len() > limit {
        kept.drain(..kept.len() - limit);
        dropped = true;
    }
    (kept, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tail_keeps_the_end() {
        let input: Vec<u8> = (0..100_000_u32)
            .map(|i| u8::try_from(i % 251).unwrap())
            .collect();
        let (kept, dropped) = tail(input.as_slice(), 1000).await;
        assert!(dropped, "the start was dropped");
        assert_eq!(kept, input[input.len() - 1000..]);
        let (kept, dropped) = tail(&b"short"[..], 1000).await;
        assert!(!dropped, "nothing was dropped");
        assert_eq!(kept, b"short");
    }

    #[test]
    fn desktop_context_holds_the_image_files() {
        let context = desktop_context().unwrap();
        let mut archive = tar::Archive::new(context.as_slice());
        let paths: Vec<String> = archive
            .entries()
            .unwrap()
            .map(|entry| entry.unwrap().path().unwrap().display().to_string())
            .collect();
        assert_eq!(
            paths,
            [
                "Dockerfile",
                "drive.mjs",
                "record.mjs",
                "tuttofare-desktop",
                "tuttofare-screen"
            ]
        );
        assert!(Docker::desktop_tag().starts_with("tuttofare-desktop:"));
    }

    #[test]
    fn reads_docker_errors() {
        assert_eq!(
            last_line(b"\nError response from daemon: No such container: x\n\n"),
            "Error response from daemon: No such container: x"
        );
        assert_eq!(last_line(b""), "");
    }
}
