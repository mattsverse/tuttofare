//! The agent runtime: a pinned pi release, run as one child process per agent in RPC mode.
//!
//! [`Runtime`] finds or installs the pi executable once and starts [`PiProcess`]es from it.

pub mod catalog;
pub mod install;
pub mod rpc;

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::OnceCell;

pub use catalog::{BUILTIN_PROVIDERS, BuiltinProvider, CatalogModel, builtin_for};
pub use install::{InstallError, PI_VERSION};
pub use rpc::{DIALOG_METHODS, Disposition, Event, PiProcess, RpcError, SpawnOptions, Streaming};

use crate::config::RuntimeArgs;

#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error(transparent)]
    Install(#[from] InstallError),
    #[error("TUTTOFARE_PI_BIN points at {0}, which is not a file")]
    MissingOverride(PathBuf),
    #[error(transparent)]
    Rpc(#[from] RpcError),
}

#[derive(Clone)]
pub struct Runtime {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Runtime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runtime")
            .field("args", &self.inner.args)
            .finish_non_exhaustive()
    }
}

struct Inner {
    args: RuntimeArgs,
    binary: OnceCell<PathBuf>,
    catalog: OnceCell<Arc<[CatalogModel]>>,
}

impl Runtime {
    #[must_use]
    pub fn new(args: RuntimeArgs) -> Self {
        Self {
            inner: Arc::new(Inner {
                args,
                binary: OnceCell::new(),
                catalog: OnceCell::new(),
            }),
        }
    }

    /// The pi executable: `TUTTOFARE_PI_BIN` if set, otherwise the pinned release, downloaded on
    /// first use. Concurrent callers share one download.
    ///
    /// # Errors
    ///
    /// When the override is not a file or the release cannot be installed.
    pub async fn pi_binary(&self) -> Result<PathBuf, RuntimeError> {
        self.inner
            .binary
            .get_or_try_init(|| async {
                let path = match &self.inner.args.pi_bin {
                    Some(path) if path.is_file() => path.clone(),
                    Some(path) => return Err(RuntimeError::MissingOverride(path.clone())),
                    None => install::ensure_installed(&self.inner.args.runtime_dir).await?,
                };
                // Children run in their own working directory, where a relative path would
                // point somewhere else.
                std::path::absolute(&path).map_err(|error| RpcError::Spawn(error).into())
            })
            .await
            .cloned()
    }

    /// Every model pi knows for the built-in providers, loaded from pi once. A failure is not
    /// cached, so the next call tries again.
    ///
    /// # Errors
    ///
    /// When pi cannot be started or does not list its models.
    pub async fn catalog(&self) -> Result<Arc<[CatalogModel]>, RuntimeError> {
        self.inner
            .catalog
            .get_or_try_init(|| async { catalog::load(self).await.map(Arc::from) })
            .await
            .cloned()
    }

    /// Starts a pi process in RPC mode.
    ///
    /// # Errors
    ///
    /// When its directories cannot be created or pi cannot be found or started.
    pub async fn spawn(&self, options: SpawnOptions) -> Result<PiProcess, RuntimeError> {
        std::fs::create_dir_all(&options.home).map_err(RpcError::Spawn)?;
        if let Some(dir) = &options.session_dir {
            std::fs::create_dir_all(dir).map_err(RpcError::Spawn)?;
        }
        Ok(PiProcess::spawn(&self.pi_binary().await?, options)?)
    }
}

/// An HTTP client for outbound calls (pi downloads, OpenAI-compatible endpoints).
pub(crate) fn http_client(
    timeout: Option<std::time::Duration>,
) -> reqwest::Result<reqwest::Client> {
    // reqwest is built without a bundled crypto provider; use ring, which sqlx already links.
    if rustls::crypto::ring::default_provider()
        .install_default()
        .is_err()
    {
        tracing::trace!("a crypto provider is already installed");
    }
    let mut builder =
        reqwest::Client::builder().user_agent(concat!("tuttofare/", env!("CARGO_PKG_VERSION")));
    if let Some(timeout) = timeout {
        builder = builder.timeout(timeout);
    }
    builder.build()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;

    /// Downloads the real pinned release and talks to it. Needs network access:
    /// `cargo test -p tuttofare-server -- --ignored real_pi`.
    #[tokio::test]
    #[ignore = "downloads pi"]
    async fn real_pi_answers_get_state() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = Runtime::new(RuntimeArgs {
            runtime_dir: dir.path().join("runtimes"),
            pi_bin: None,
        });
        let pi = runtime
            .spawn(SpawnOptions {
                name: "real".into(),
                workdir: dir.path().to_owned(),
                home: dir.path().join("home"),
                session_dir: Some(dir.path().join("sessions")),
                args: vec![],
                env: vec![],
            })
            .await
            .unwrap();
        let state = pi.request(json!({"type": "get_state"})).await.unwrap();
        assert_eq!(state["isStreaming"], false);
        // No provider credentials: the prompt is rejected, not hung.
        assert!(matches!(
            pi.prompt("hello").await,
            Err(RpcError::Rejected { .. })
        ));
        assert!(
            pi.shutdown(Duration::from_secs(10))
                .await
                .unwrap()
                .success()
        );
    }

    /// Checks the pinned provider table against the real pi: each variable unlocks exactly the
    /// listed provider ids. Run it after bumping `PI_VERSION`.
    #[tokio::test]
    #[ignore = "downloads pi"]
    async fn real_pi_provider_table_matches() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = Runtime::new(RuntimeArgs {
            runtime_dir: dir.path().join("runtimes"),
            pi_bin: None,
        });
        for provider in BUILTIN_PROVIDERS {
            let home = dir.path().join(provider.env_var);
            let pi = runtime
                .spawn(SpawnOptions {
                    name: provider.env_var.into(),
                    workdir: dir.path().to_owned(),
                    home,
                    session_dir: None,
                    args: vec![],
                    env: vec![(provider.env_var.into(), "x".into())],
                })
                .await
                .unwrap();
            let data = pi
                .request(json!({"type": "get_available_models"}))
                .await
                .unwrap();
            pi.shutdown(Duration::from_secs(10)).await.unwrap();
            let mut ids: Vec<&str> = data["models"]
                .as_array()
                .unwrap()
                .iter()
                .map(|model| model["provider"].as_str().unwrap())
                .collect();
            ids.sort_unstable();
            ids.dedup();
            let mut expected = provider.pi_ids.to_vec();
            expected.sort_unstable();
            assert_eq!(ids, expected, "{}", provider.env_var);
        }
        assert!(!runtime.catalog().await.unwrap().is_empty());
    }
}
