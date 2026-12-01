use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;
use tuttofare_server::agents::{Supervisor, subagents};
use tuttofare_server::app::{self, AppState};
use tuttofare_server::auth::Passkeys;
use tuttofare_server::auth::setup::SetupGate;
use tuttofare_server::channels::Channels;
use tuttofare_server::computers::{Computers, Providers};
use tuttofare_server::config::{
    ChannelArgs, ComputerArgs, Config, DatabaseArgs, RuntimeArgs, ServeArgs,
};
use tuttofare_server::connectors::Connectors;
use tuttofare_server::db::Db;
use tuttofare_server::runtime::Runtime;
use tuttofare_server::secrets::{Cipher, Secrets};
use tuttofare_server::triggers::Scheduler;

#[derive(Parser)]
#[command(name = "tuttofare", version, about = "Tuttofare server")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run migrations and serve the API and web app.
    Serve {
        #[command(flatten)]
        database: DatabaseArgs,
        #[command(flatten)]
        serve: Box<ServeArgs>,
        #[command(flatten)]
        runtime: RuntimeArgs,
        #[command(flatten)]
        computers: ComputerArgs,
        #[command(flatten)]
        channels: Box<ChannelArgs>,
    },
    /// Download and verify the pinned pi release, then print its path. Docker images run this at
    /// build time so the server never downloads at runtime.
    InstallPi {
        #[command(flatten)]
        runtime: RuntimeArgs,
    },
    /// Apply pending database migrations and exit.
    Migrate {
        #[command(flatten)]
        database: DatabaseArgs,
    },
    /// Write the OpenAPI document (stdout without --output).
    Openapi {
        #[arg(long)]
        output: Option<PathBuf>,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,tower_http=info,sqlx=warn")),
        )
        .init();
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        #[expect(
            clippy::print_stderr,
            reason = "a CLI reports its fatal error on stderr"
        )]
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    match cli.command {
        Command::Openapi { output } => {
            let json = tuttofare_server::openapi::to_json();
            match output {
                Some(path) => {
                    if let Some(parent) = path.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(path, json)?;
                }
                #[expect(clippy::print_stdout, reason = "the document is the command's output")]
                None => print!("{json}"),
            }
        }
        Command::Migrate { database } => {
            Db::connect(&database.database_url).await?.migrate().await?;
            tracing::info!("migrations applied");
        }
        #[expect(clippy::print_stdout, reason = "the path is the command's output")]
        Command::InstallPi { runtime } => {
            println!("{}", Runtime::new(runtime).pi_binary().await?.display());
        }
        Command::Serve {
            database,
            serve,
            runtime,
            computers,
            channels,
        } => {
            // Held until exit: two servers on one data directory would each run every agent.
            let _lock = lock_data_dir(&serve.data_dir)?;
            let db = Db::connect(&database.database_url).await?;
            db.migrate().await?;
            let config = Config::new(serve.origin);
            let setup = setup_gate(&db, &config).await?;
            spawn_session_cleanup(db.clone());
            let runtime = Runtime::new(runtime);
            spawn_runtime_install(runtime.clone());
            let cipher = Cipher::load(
                serve.secret_key.as_deref(),
                &serve.data_dir.join("secret.key"),
            )?;
            let scheduler = Scheduler::new();
            let computers = Computers::new(db.clone(), cipher.clone(), Providers::new(&computers));
            let connectors = Connectors::new(db.clone(), cipher.clone(), &config.origin)?;
            connectors.set_catalog_url(&serve.connector_catalog);
            let secrets = Secrets::new(db.clone(), cipher.clone())?;
            let agents = Supervisor::new(
                db.clone(),
                runtime,
                secrets.clone(),
                scheduler.clone(),
                computers.clone(),
                connectors.clone(),
                &serve.data_dir.join("agents"),
            )?;
            // Conversations resume where readers left them.
            agents.load_streams().await?;
            // Bind first: a server that cannot serve must not start agents.
            let listener = tokio::net::TcpListener::bind(serve.listen).await?;
            // Agents reach their connectors through this server.
            connectors.set_local_addr(listener.local_addr()?);
            let resumed = agents.resume_all().await?;
            if resumed > 0 {
                tracing::info!(count = resumed, "resuming agents");
            }
            let channels = Channels::new(
                db.clone(),
                cipher.clone(),
                agents.clone(),
                &config.origin,
                *channels,
            )?;
            let bots = channels.spawn().await?;
            if bots > 0 {
                tracing::info!(count = bots, "connecting chat bots");
            }
            scheduler.spawn(db.clone(), agents.clone());
            computers.spawn_sweeper();
            subagents::spawn_sweeper(&agents);
            tracing::info!(listen = %serve.listen, origin = %config.origin, "serving");
            let router = app::router(AppState {
                db,
                passkeys: Passkeys::new(&config.origin),
                config,
                setup,
                cipher,
                secrets,
                agents: agents.clone(),
                scheduler,
                computers,
                connectors,
                channels,
            });
            axum::serve(listener, router)
                .with_graceful_shutdown(shutdown_signal())
                .await?;
            // Desired states stay as they are, so these agents resume on the next start.
            tracing::info!("stopping agents");
            agents.shutdown_all().await;
        }
    }
    Ok(())
}

fn lock_data_dir(data_dir: &std::path::Path) -> Result<std::fs::File, Box<dyn std::error::Error>> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join("tuttofare.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!(
            "another tuttofare server is using {}; stop it first",
            data_dir.display()
        )
        .into()),
        Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

async fn setup_gate(db: &Db, config: &Config) -> Result<SetupGate, Box<dyn std::error::Error>> {
    let users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(db.pool())
        .await?;
    if users > 0 {
        return Ok(SetupGate::default());
    }
    let token = tuttofare_server::auth::new_setup_token();
    tracing::warn!(
        "no accounts yet. Create the admin account at {}/setup?token={token}",
        config.origin
    );
    Ok(SetupGate::with_token(token))
}

fn spawn_session_cleanup(db: Db) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_hours(1));
        loop {
            interval.tick().await;
            match tuttofare_server::auth::delete_expired_sessions(&db).await {
                Ok(0) => {}
                Ok(count) => tracing::info!(count, "deleted expired sessions"),
                Err(error) => tracing::warn!(%error, "could not delete expired sessions"),
            }
        }
    });
}

/// Fetches pi in the background so the first agent does not wait for the download. A failure is
/// not fatal: the next agent start tries again.
fn spawn_runtime_install(runtime: Runtime) {
    tokio::spawn(async move {
        match runtime.pi_binary().await {
            Ok(path) => tracing::info!(path = %path.display(), "pi runtime ready"),
            Err(error) => tracing::warn!(%error, "pi runtime is not available yet"),
        }
    });
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(%error, "could not listen for Ctrl-C");
        }
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}
