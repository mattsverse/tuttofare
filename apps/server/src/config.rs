use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use clap::Args;

#[derive(Debug, Clone, Args)]
pub struct DatabaseArgs {
    /// `sqlite://path/to/file.db` or `postgres://user:pass@host/db`.
    #[arg(
        long,
        env = "TUTTOFARE_DATABASE_URL",
        default_value = "sqlite://data/tuttofare.db"
    )]
    pub database_url: String,
}

#[derive(Debug, Clone, Args)]
pub struct ServeArgs {
    #[arg(long, env = "TUTTOFARE_LISTEN", default_value = "127.0.0.1:8787")]
    pub listen: SocketAddr,
    /// The public URL people open in a browser. An `https://` origin turns on secure cookies.
    #[arg(
        long,
        env = "TUTTOFARE_ORIGIN",
        default_value = "http://127.0.0.1:8888"
    )]
    pub origin: String,
    /// Agent files, conversation history and the secret key file live here.
    #[arg(long, env = "TUTTOFARE_DATA_DIR", default_value = "data")]
    pub data_dir: PathBuf,
    /// The key that encrypts secrets, 32 bytes base64-encoded. Without it the server creates
    /// `<data-dir>/secret.key` on first start.
    #[arg(long, env = "TUTTOFARE_SECRET_KEY", hide_env_values = true)]
    pub secret_key: Option<String>,
    /// Where the connector catalog's `index.json` is fetched from. Empty turns the catalog off.
    #[arg(
        long,
        env = "TUTTOFARE_CONNECTOR_CATALOG",
        default_value = "https://raw.githubusercontent.com/mattsverse/tuttofare-connectors/main/index.json"
    )]
    pub connector_catalog: String,
}

#[derive(Debug, Clone, Args)]
pub struct RuntimeArgs {
    /// Where agent runtimes (pi releases) are installed.
    #[arg(long, env = "TUTTOFARE_RUNTIME_DIR", default_value = "data/runtimes")]
    pub runtime_dir: PathBuf,
    /// Use this pi executable instead of downloading the pinned release.
    #[arg(long, env = "TUTTOFARE_PI_BIN")]
    pub pi_bin: Option<PathBuf>,
}

#[derive(Debug, Clone, Args)]
pub struct ComputerArgs {
    /// The `docker` command the Docker computer provider runs. It uses the server user's Docker
    /// context and `DOCKER_HOST`.
    #[arg(long, env = "TUTTOFARE_DOCKER_BIN", default_value = "docker")]
    pub docker_bin: PathBuf,
    /// The image new Docker computers start from when none is given. `tuttofare-desktop`, the
    /// default, is a desktop Tuttofare builds itself, with a screen people can watch and control.
    #[arg(
        long,
        env = "TUTTOFARE_DOCKER_IMAGE",
        default_value = "tuttofare-desktop"
    )]
    pub docker_image: String,
    /// The boat.dev API the boat computer provider talks to, on each space's own boat account.
    #[arg(
        long,
        env = "TUTTOFARE_BOAT_API_URL",
        default_value = "https://boat.dev/api/v1"
    )]
    pub boat_api_url: String,
    /// The client ID of a boat OAuth app, to let owners connect boat.dev by signing in rather than
    /// pasting an API key. Its redirect URI is `<origin>/api/v1/computer-providers/oauth/callback`.
    #[arg(long, env = "TUTTOFARE_BOAT_CLIENT_ID")]
    pub boat_client_id: Option<String>,
    /// The boat OAuth app's client secret. Leave it out for an app made with `--no-secret`.
    #[arg(long, env = "TUTTOFARE_BOAT_CLIENT_SECRET", hide_env_values = true)]
    pub boat_client_secret: Option<String>,
    /// The authorization server boat sign-ins go through.
    #[arg(
        long,
        env = "TUTTOFARE_BOAT_OAUTH_ISSUER",
        default_value = "https://boat.dev"
    )]
    pub boat_oauth_issuer: String,
}

impl ComputerArgs {
    /// The boat OAuth app, when one is configured.
    #[must_use]
    pub fn boat_client(&self) -> Option<crate::computers::BoatClient> {
        let id = self.boat_client_id.as_deref()?.trim();
        (!id.is_empty()).then(|| crate::computers::BoatClient {
            id: id.to_owned(),
            secret: self
                .boat_client_secret
                .as_deref()
                .map(str::trim)
                .filter(|secret| !secret.is_empty())
                .map(str::to_owned),
            issuer: self.boat_oauth_issuer.clone(),
        })
    }
}

/// Where the chat platforms' APIs are, for agents' bots. Tests point these at fakes.
#[derive(Debug, Clone, Args)]
pub struct ChannelArgs {
    /// The Telegram Bot API.
    #[arg(
        long,
        env = "TUTTOFARE_TELEGRAM_API_URL",
        default_value = "https://api.telegram.org"
    )]
    pub telegram_api_url: String,
    /// The Discord HTTP API. The Gateway's address comes from it.
    #[arg(
        long,
        env = "TUTTOFARE_DISCORD_API_URL",
        default_value = "https://discord.com/api/v10"
    )]
    pub discord_api_url: String,
    /// The Slack Web API. The Socket Mode address comes from it.
    #[arg(
        long,
        env = "TUTTOFARE_SLACK_API_URL",
        default_value = "https://slack.com/api"
    )]
    pub slack_api_url: String,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub origin: String,
    pub session_ttl: Duration,
}

impl Config {
    #[must_use]
    pub fn new(origin: impl Into<String>) -> Self {
        Self {
            origin: origin.into().trim_end_matches('/').to_owned(),
            session_ttl: Duration::from_hours(720),
        }
    }

    #[must_use]
    pub fn secure_cookies(&self) -> bool {
        self.origin.starts_with("https://")
    }
}
