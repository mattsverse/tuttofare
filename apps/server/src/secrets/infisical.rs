//! Reads a space's secrets from [Infisical](https://infisical.com), signed in as a machine
//! identity with Universal Auth.
//!
//! - Sign-in: `POST {site}/api/v1/auth/universal-auth/login` with the client ID and secret. The
//!   access token is kept in memory per space and replaced a minute before it expires, or when
//!   Infisical refuses it.
//! - Secrets: `GET {site}/api/v4/secrets` for one project, environment and folder, with
//!   references expanded and imports included. The folder's own secrets win over imported ones,
//!   and of two imports the later one wins, as in Infisical.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use utoipa::ToSchema;

use crate::error::{ApiError, ApiResult};

const TIMEOUT: Duration = Duration::from_secs(15);
/// A token this close to expiring is replaced before use.
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);
pub(super) const DEFAULT_SITE: &str = "https://app.infisical.com";

/// Where a space's secrets are in Infisical. Holds no secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct InfisicalConfig {
    /// Infisical's address, such as `https://app.infisical.com`, `https://eu.infisical.com` or a
    /// self-hosted instance.
    pub site_url: String,
    /// The project's id (Project Settings).
    pub project_id: String,
    /// The environment's slug, such as `prod`.
    pub environment: String,
    /// The folder, such as `/` or `/agents`. Subfolders are not read.
    pub secret_path: String,
    /// The machine identity's Universal Auth client ID.
    pub client_id: String,
}

impl InfisicalConfig {
    /// Checks and normalizes what an owner entered.
    pub(super) fn validated(self) -> ApiResult<Self> {
        let bad = |message: &str| ApiError::BadRequest("invalid_secret_source", message.to_owned());
        let site_url = self.site_url.trim().trim_end_matches('/').to_owned();
        let site_url = if site_url.is_empty() {
            DEFAULT_SITE.to_owned()
        } else {
            site_url
        };
        match reqwest::Url::parse(&site_url) {
            Ok(url)
                // No credentials in the address: it is stored and shown in plain text.
                if matches!(url.scheme(), "http" | "https")
                    && url.host().is_some()
                    && url.path() == "/"
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none() =>
            {
                Ok(())
            }
            _ => Err(bad(
                "Enter Infisical's address, such as https://app.infisical.com.",
            )),
        }?;
        let token = |value: &str, max: usize| {
            let value = value.trim();
            ((1..=max).contains(&value.len()) && !value.chars().any(char::is_whitespace))
                .then(|| value.to_owned())
        };
        let project_id =
            token(&self.project_id, 100).ok_or_else(|| bad("Enter the project's id."))?;
        let environment = token(&self.environment, 64)
            .ok_or_else(|| bad("Enter the environment's slug, such as prod."))?;
        let client_id = token(&self.client_id, 200)
            .ok_or_else(|| bad("Enter the machine identity's client ID."))?;
        let path = self.secret_path.trim().trim_end_matches('/');
        let secret_path = format!("/{}", path.trim_start_matches('/'));
        if secret_path.len() > 500 || secret_path.chars().any(char::is_whitespace) {
            return Err(bad("Enter a folder path such as / or /agents."));
        }
        Ok(Self {
            site_url,
            project_id,
            environment,
            secret_path,
            client_id,
        })
    }
}

/// One secret Infisical gave. No `Debug`: it holds the value.
#[derive(Clone)]
pub(super) struct Fetched {
    pub name: String,
    /// `None` when Infisical hides the value from this identity.
    pub value: Option<String>,
    pub created_at: Option<i64>,
    pub updated_at: Option<i64>,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    /// `reason` is a fixed phrase, never the transport error itself: that can quote URLs the
    /// other side chose, such as a redirect carrying a token.
    #[error("could not reach Infisical at {site}: {reason}")]
    Unreachable { site: String, reason: &'static str },
    // Only the status of a refusal is kept, never Infisical's own text: members see these
    // messages in agents' status, and a proxy in front of Infisical may echo what it was sent.
    #[error("Infisical refused the machine identity's client ID or secret ({0})")]
    SignIn(reqwest::StatusCode),
    #[error(
        "Infisical refused to list the secrets ({0}); check the project id, environment, folder and the identity's access"
    )]
    List(reqwest::StatusCode),
    #[error("Infisical answered something other than what its API documents")]
    Unexpected,
    #[error("Infisical's address is not a URL: {0}")]
    Address(String),
}

impl Error {
    fn unreachable(config: &InfisicalConfig, error: &reqwest::Error) -> Self {
        let reason = if error.is_timeout() {
            "it did not answer in time"
        } else if error.is_redirect() {
            "it redirected too often"
        } else if error.is_connect() {
            "the connection failed"
        } else {
            "the request failed"
        };
        Self::Unreachable {
            site: config.site_url.clone(),
            reason,
        }
    }

    /// While reading secrets to run something: Infisical may come back.
    pub(super) fn unavailable(&self) -> ApiError {
        ApiError::Unavailable(
            "secret_source_unavailable",
            format!("Could not read the space's secrets: {self}."),
        )
    }

    /// While an owner connects the space.
    pub(super) fn rejected(&self) -> ApiError {
        ApiError::BadRequest(
            "secret_source_rejected",
            format!("Could not read secrets with these settings: {self}."),
        )
    }
}

struct Token {
    /// The settings it was issued for: other settings need another sign-in.
    issued_for: (InfisicalConfig, String),
    access: String,
    expires: Instant,
}

/// Talks to Infisical and keeps each space's access token.
pub(super) struct Client {
    http: reqwest::Client,
    tokens: Mutex<HashMap<String, Token>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginResponse {
    access_token: String,
    expires_in: u64,
}

#[derive(Deserialize)]
struct ListResponse {
    secrets: Vec<RawSecret>,
    #[serde(default)]
    imports: Vec<RawImport>,
}

#[derive(Deserialize)]
struct RawImport {
    #[serde(default)]
    secrets: Vec<RawSecret>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSecret {
    secret_key: String,
    #[serde(default)]
    secret_value: String,
    #[serde(default)]
    secret_value_hidden: bool,
    created_at: Option<String>,
    updated_at: Option<String>,
}

impl RawSecret {
    fn into_fetched(self) -> Fetched {
        let millis = |at: Option<String>| {
            at.and_then(|at| at.parse::<jiff::Timestamp>().ok())
                .map(jiff::Timestamp::as_millisecond)
        };
        Fetched {
            value: (!self.secret_value_hidden).then_some(self.secret_value),
            created_at: millis(self.created_at),
            updated_at: millis(self.updated_at),
            name: self.secret_key,
        }
    }
}

impl Client {
    pub(super) fn new() -> reqwest::Result<Self> {
        Ok(Self {
            http: crate::runtime::http_client(Some(TIMEOUT))?,
            tokens: Mutex::default(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Token>> {
        self.tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Drops the space's token, after its settings changed.
    pub(super) fn forget(&self, space_id: &str) {
        self.lock().remove(space_id);
    }

    /// The space's secrets. `space_id` keys the token cache; `None` signs in afresh and keeps
    /// nothing, to check settings an owner entered.
    pub(super) async fn fetch(
        &self,
        space_id: Option<&str>,
        config: &InfisicalConfig,
        client_secret: &str,
    ) -> Result<Vec<Fetched>, Error> {
        let issued_for = (config.clone(), client_secret.to_owned());
        let cached = space_id.and_then(|space_id| {
            self.lock()
                .get(space_id)
                .filter(|token| {
                    token.issued_for == issued_for && token.expires > Instant::now() + EXPIRY_MARGIN
                })
                .map(|token| token.access.clone())
        });
        if let Some(access) = cached {
            match self.list(config, &access).await {
                Err(Error::List(reqwest::StatusCode::UNAUTHORIZED)) => {
                    tracing::debug!("Infisical refused a cached token; signing in again");
                }
                other => return other,
            }
        }
        let token = self.login(config, client_secret).await?;
        let secrets = self.list(config, &token.access_token).await;
        if let Some(space_id) = space_id {
            self.lock().insert(
                space_id.to_owned(),
                Token {
                    issued_for,
                    access: token.access_token,
                    expires: Instant::now() + Duration::from_secs(token.expires_in),
                },
            );
        }
        secrets
    }

    async fn login(
        &self,
        config: &InfisicalConfig,
        client_secret: &str,
    ) -> Result<LoginResponse, Error> {
        let unreachable = |error| Error::unreachable(config, &error);
        let response = self
            .http
            .post(format!(
                "{}/api/v1/auth/universal-auth/login",
                config.site_url
            ))
            .form(&[
                ("clientId", config.client_id.as_str()),
                ("clientSecret", client_secret),
            ])
            .send()
            .await
            .map_err(unreachable)?;
        if !response.status().is_success() {
            return Err(Error::SignIn(response.status()));
        }
        #[expect(
            clippy::map_err_ignore,
            reason = "the parser's detail means nothing to the person connecting"
        )]
        response.json().await.map_err(|_| Error::Unexpected)
    }

    async fn list(&self, config: &InfisicalConfig, access: &str) -> Result<Vec<Fetched>, Error> {
        let mut url = reqwest::Url::parse(&format!("{}/api/v4/secrets", config.site_url))
            .map_err(|error| Error::Address(error.to_string()))?;
        url.query_pairs_mut()
            .append_pair("projectId", &config.project_id)
            .append_pair("environment", &config.environment)
            .append_pair("secretPath", &config.secret_path)
            .append_pair("recursive", "false")
            .append_pair("expandSecretReferences", "true")
            .append_pair("includeImports", "true")
            .append_pair("viewSecretValue", "true");
        let response = self
            .http
            .get(url)
            .bearer_auth(access)
            .send()
            .await
            .map_err(|error| Error::unreachable(config, &error))?;
        if !response.status().is_success() {
            return Err(Error::List(response.status()));
        }
        #[expect(
            clippy::map_err_ignore,
            reason = "the parser's detail means nothing to the person connecting"
        )]
        let body: ListResponse = response.json().await.map_err(|_| Error::Unexpected)?;
        Ok(merge(body))
    }
}

/// One secret per name: later imports over earlier ones, the folder's own over all imports.
fn merge(body: ListResponse) -> Vec<Fetched> {
    let mut by_name = BTreeMap::new();
    let imported = body.imports.into_iter().flat_map(|import| import.secrets);
    for secret in imported.chain(body.secrets) {
        let secret = secret.into_fetched();
        by_name.insert(secret.name.clone(), secret);
    }
    by_name.into_values().collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn config(site_url: &str, secret_path: &str) -> InfisicalConfig {
        InfisicalConfig {
            site_url: site_url.into(),
            project_id: " p1 ".into(),
            environment: "prod".into(),
            secret_path: secret_path.into(),
            client_id: "c1".into(),
        }
    }

    #[test]
    fn normalizes_settings() {
        let clean = config("", "agents/").validated().unwrap();
        assert_eq!(clean.site_url, DEFAULT_SITE);
        assert_eq!(clean.secret_path, "/agents");
        assert_eq!(clean.project_id, "p1");
        assert_eq!(
            config("https://eu.infisical.com/", "/")
                .validated()
                .unwrap()
                .secret_path,
            "/"
        );
        assert!(config("ftp://x", "/").validated().is_err());
        assert!(config("https://x/api", "/").validated().is_err());
        assert!(config("https://x", "/a b").validated().is_err());
        for leaky in [
            "https://u:p@x",
            "https://u@x",
            "https://x?a=1",
            "https://x#f",
        ] {
            assert!(config(leaky, "/").validated().is_err(), "{leaky}");
        }
    }

    #[test]
    fn own_secrets_win_over_imports_and_later_imports_over_earlier() {
        let body: ListResponse = serde_json::from_value(json!({
            "secrets": [{"secretKey": "A", "secretValue": "own", "secretValueHidden": false,
                         "createdAt": "2026-11-01T10:00:00.000Z", "updatedAt": "2026-11-02T10:00:00.000Z"}],
            "imports": [
                {"secretPath": "/", "environment": "x", "secrets": [
                    {"secretKey": "A", "secretValue": "first", "secretValueHidden": false},
                    {"secretKey": "B", "secretValue": "first", "secretValueHidden": false}]},
                {"secretPath": "/", "environment": "y", "secrets": [
                    {"secretKey": "B", "secretValue": "second", "secretValueHidden": false},
                    {"secretKey": "C", "secretValue": "", "secretValueHidden": true}]},
            ],
        }))
        .unwrap();
        let merged = merge(body);
        let values: Vec<_> = merged
            .iter()
            .map(|s| (s.name.as_str(), s.value.as_deref()))
            .collect();
        assert_eq!(
            values,
            [("A", Some("own")), ("B", Some("second")), ("C", None)]
        );
        assert_eq!(merged[0].updated_at, Some(1_793_613_600_000));
        assert_eq!(merged[1].updated_at, None);
    }
}
