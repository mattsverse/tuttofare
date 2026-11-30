//! Where agents get their models.
//!
//! - **Built-in providers** are pi's API-key providers (see [`crate::runtime::catalog`]). One is
//!   connected when the space has a secret named after pi's variable, such as
//!   `ANTHROPIC_API_KEY`, which every agent of the space receives. A space can send one to another
//!   base URL, such as a proxy or gateway that speaks the provider's own API, so its models keep
//!   their capabilities (images included). The override goes into `models.json` as
//!   `{"providers": {"anthropic": {"baseUrl": …}}}`, which pi applies to its built-in provider.
//! - **Custom providers** are OpenAI-compatible endpoints. At launch an agent's
//!   `~/.pi/agent/models.json` is written with all of its space's endpoints. An endpoint's key is
//!   one of the space's secrets, named on the endpoint, so it comes from wherever the space keeps
//!   its secrets. Keys go in as environment variables (`TUTTOFARE_PROVIDER_KEY_<SLUG>`), never
//!   into the file.

mod routes;

use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

pub use routes::router;

use crate::auth::CurrentUser;
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::runtime::{BUILTIN_PROVIDERS, builtin_for};
use crate::secrets::Secrets;
use crate::time::now_millis;

/// pi refuses a provider without a key; keyless local servers get this placeholder.
const NO_KEY: &str = "not-needed";
const MAX_MODELS: usize = 500;
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// An OpenAI-compatible endpoint. The key is never returned.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CustomProvider {
    pub id: String,
    /// The provider part of `provider/model`, such as `ollama`.
    pub slug: String,
    pub name: String,
    /// Base URL of the OpenAI-compatible API, such as `http://localhost:11434/v1`.
    pub base_url: String,
    /// The space's secret that holds the key, such as `OLLAMA_API_KEY`. `None` for servers
    /// without keys.
    pub api_key_secret: Option<String>,
    /// Model ids agents may choose.
    pub models: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    space_id: String,
    slug: String,
    name: String,
    base_url: String,
    api_key_secret: Option<String>,
    models: String,
    created_at: i64,
    updated_at: i64,
}

impl Row {
    fn view(&self) -> CustomProvider {
        CustomProvider {
            id: self.id.clone(),
            slug: self.slug.clone(),
            name: self.name.clone(),
            base_url: self.base_url.clone(),
            api_key_secret: self.api_key_secret.clone(),
            models: serde_json::from_str(&self.models).unwrap_or_default(),
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

/// The variable an agent reads a custom provider's key from.
#[must_use]
pub fn key_env_var(slug: &str) -> String {
    format!(
        "TUTTOFARE_PROVIDER_KEY_{}",
        slug.to_ascii_uppercase().replace('-', "_")
    )
}

// --- Validation -------------------------------------------------------------------------------

pub(crate) fn validate_slug(slug: &str) -> ApiResult<String> {
    let slug = slug.trim().to_owned();
    let valid = (1..=40).contains(&slug.len())
        && slug.starts_with(|c: char| c.is_ascii_lowercase())
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !valid {
        return Err(ApiError::BadRequest(
            "invalid_provider_id",
            "Use 1 to 40 lower-case letters, digits and -, starting with a letter, such as `ollama`."
                .into(),
        ));
    }
    if builtin_for(&slug).is_some() {
        return Err(ApiError::BadRequest(
            "reserved_provider_id",
            format!("`{slug}` is a built-in provider. Choose another id."),
        ));
    }
    Ok(slug)
}

/// An http(s) URL with a host, without trailing slashes.
fn http_url(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/');
    reqwest::Url::parse(url)
        .ok()
        .filter(|parsed| matches!(parsed.scheme(), "http" | "https") && parsed.host().is_some())
        .map(|_| url.to_owned())
}

pub(crate) fn validate_base_url(url: &str) -> ApiResult<String> {
    http_url(url).ok_or_else(|| {
        ApiError::BadRequest(
            "invalid_base_url",
            "Enter the API's base URL, such as http://localhost:11434/v1.".into(),
        )
    })
}

/// A built-in provider's base URL; empty means pi's own.
pub(crate) fn validate_builtin_base_url(url: &str) -> ApiResult<Option<String>> {
    if url.trim().is_empty() {
        return Ok(None);
    }
    http_url(url).map(Some).ok_or_else(|| {
        ApiError::BadRequest(
            "invalid_base_url",
            "Enter an http or https URL, such as https://gateway.example.com.".into(),
        )
    })
}

pub(crate) fn validate_models(models: &[String]) -> ApiResult<Vec<String>> {
    let mut clean: Vec<String> = Vec::new();
    for model in models {
        let model = model.trim();
        if model.is_empty() {
            continue;
        }
        if model.len() > 200 || model.chars().any(char::is_whitespace) {
            return Err(ApiError::BadRequest(
                "invalid_model_id",
                format!("`{model}` is not a model id."),
            ));
        }
        if !clean.iter().any(|existing| existing == model) {
            clean.push(model.to_owned());
        }
    }
    if clean.len() > MAX_MODELS {
        return Err(ApiError::BadRequest(
            "too_many_models",
            format!("List at most {MAX_MODELS} models."),
        ));
    }
    Ok(clean)
}

/// The secret an endpoint's key is read from; empty means the endpoint has no key.
pub(crate) fn validate_key_secret(name: &str) -> ApiResult<Option<String>> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(None);
    }
    crate::secrets::validate_name(name)?;
    Ok(Some(name.to_owned()))
}

fn validate_name(name: &str) -> ApiResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(ApiError::BadRequest(
            "invalid_provider_name",
            "Enter a name of 1 to 100 characters.".into(),
        ));
    }
    Ok(name.to_owned())
}

/// Checks that an agent's `provider/model` can run for `space_id`: a built-in provider must be
/// connected, a custom one must exist.
pub(crate) async fn check_model(
    secrets: &Secrets,
    db: &Db,
    space_id: &str,
    model: &str,
) -> ApiResult<()> {
    let provider = model
        .split_once('/')
        .map_or(model, |(provider, _)| provider);
    if let Some(builtin) = builtin_for(provider) {
        let connected = secrets
            .list(space_id)
            .await?
            .secrets
            .iter()
            .any(|secret| secret.name == builtin.env_var);
        return if connected {
            Ok(())
        } else {
            Err(ApiError::BadRequest(
                "provider_not_connected",
                format!("Connect {} in Providers first.", builtin.name),
            ))
        };
    }
    if get_by_slug(db, space_id, provider).await?.is_some() {
        return Ok(());
    }
    Err(ApiError::BadRequest(
        "unknown_provider",
        format!(
            "`{provider}` is not a provider. Pick one from Providers or add an OpenAI-compatible endpoint."
        ),
    ))
}

/// Checks that the key of `model`'s provider can be read as agents get it: a secret that no
/// longer decrypts, or an empty one, counts as missing. [`check_model`] only checks that the secret is listed, so an
/// agent a person made can show why it cannot start; this is for when another model can be used.
pub(crate) async fn check_key(
    secrets: &Secrets,
    db: &Db,
    space_id: &str,
    model: &str,
) -> ApiResult<()> {
    let provider = model
        .split_once('/')
        .map_or(model, |(provider, _)| provider);
    let (name, key) = if let Some(builtin) = builtin_for(provider) {
        (builtin.name.to_owned(), builtin.env_var.to_owned())
    } else {
        let Some(found) = get_by_slug(db, space_id, provider)
            .await?
            .and_then(|custom| custom.api_key_secret.map(|key| (custom.name, key)))
        else {
            return Ok(());
        };
        found
    };
    // pi treats an empty key as none.
    let value = secrets.value(space_id, &key).await?;
    if value.is_some_and(|value| !value.trim().is_empty()) {
        return Ok(());
    }
    Err(ApiError::BadRequest(
        "missing_key_secret",
        format!("The key of {name} is missing: the space has no secret {key}."),
    ))
}

// --- Repository -------------------------------------------------------------------------------

async fn rows(db: &Db, space_id: &str) -> ApiResult<Vec<Row>> {
    Ok(sqlx::query_as(
        "SELECT id, space_id, slug, name, base_url, api_key_secret, models, created_at, \
         updated_at FROM custom_providers WHERE space_id = $1 ORDER BY name",
    )
    .bind(space_id)
    .fetch_all(db.pool())
    .await?)
}

async fn get_in_space(db: &Db, space_id: &str, id: &str) -> ApiResult<Row> {
    let row: Option<Row> = sqlx::query_as(
        "SELECT id, space_id, slug, name, base_url, api_key_secret, models, created_at, \
         updated_at FROM custom_providers WHERE id = $1 AND space_id = $2",
    )
    .bind(id)
    .bind(space_id)
    .fetch_optional(db.pool())
    .await?;
    row.ok_or(ApiError::NotFound)
}

/// The endpoint if the signed-in person owns its space. Endpoints of spaces they do not belong
/// to are reported as not found.
async fn get_managed(db: &Db, current: &CurrentUser, id: &str) -> ApiResult<Row> {
    let space_id: String =
        sqlx::query_scalar("SELECT space_id FROM custom_providers WHERE id = $1")
            .bind(id)
            .fetch_optional(db.pool())
            .await?
            .ok_or(ApiError::NotFound)?;
    crate::spaces::require_owner(db, current, &space_id).await?;
    get_in_space(db, &space_id, id).await
}

async fn get_by_slug(db: &Db, space_id: &str, slug: &str) -> ApiResult<Option<Row>> {
    Ok(sqlx::query_as(
        "SELECT id, space_id, slug, name, base_url, api_key_secret, models, created_at, \
         updated_at FROM custom_providers WHERE space_id = $1 AND slug = $2",
    )
    .bind(space_id)
    .bind(slug)
    .fetch_optional(db.pool())
    .await?)
}

async fn save(db: &Db, row: &Row, insert: bool) -> ApiResult<()> {
    let sql = if insert {
        "INSERT INTO custom_providers (id, space_id, slug, name, base_url, api_key_secret, \
         models, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)"
    } else {
        "UPDATE custom_providers SET space_id = $2, slug = $3, name = $4, base_url = $5, \
         api_key_secret = $6, models = $7, created_at = $8, updated_at = $9 WHERE id = $1"
    };
    let result = sqlx::query(sql)
        .bind(&row.id)
        .bind(&row.space_id)
        .bind(&row.slug)
        .bind(&row.name)
        .bind(&row.base_url)
        .bind(&row.api_key_secret)
        .bind(&row.models)
        .bind(row.created_at)
        .bind(row.updated_at)
        .execute(db.pool())
        .await;
    match result {
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            Err(ApiError::Conflict(
                "provider_id_taken",
                format!("You already have a provider with the id `{}`.", row.slug),
            ))
        }
        other => other.map(|_| ()).map_err(Into::into),
    }
}

async fn delete(db: &Db, id: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM custom_providers WHERE id = $1")
        .bind(id)
        .execute(db.pool())
        .await?;
    Ok(())
}

/// The space's built-in provider base URLs, by pi provider id.
async fn builtin_base_urls(db: &Db, space_id: &str) -> ApiResult<Vec<(String, String)>> {
    Ok(sqlx::query_as(
        "SELECT provider, base_url FROM builtin_provider_settings WHERE space_id = $1 \
         ORDER BY provider",
    )
    .bind(space_id)
    .fetch_all(db.pool())
    .await?)
}

/// Sets or, with `None`, clears a built-in provider's base URL. Returns whether it changed.
async fn set_builtin_base_url(
    db: &Db,
    space_id: &str,
    provider: &str,
    base_url: Option<&str>,
) -> ApiResult<bool> {
    let current: Option<String> = sqlx::query_scalar(
        "SELECT base_url FROM builtin_provider_settings WHERE space_id = $1 AND provider = $2",
    )
    .bind(space_id)
    .bind(provider)
    .fetch_optional(db.pool())
    .await?;
    if current.as_deref() == base_url {
        return Ok(false);
    }
    let now = now_millis();
    match (current, base_url) {
        (_, None) => {
            sqlx::query(
                "DELETE FROM builtin_provider_settings WHERE space_id = $1 AND provider = $2",
            )
            .bind(space_id)
            .bind(provider)
            .execute(db.pool())
            .await?;
        }
        (None, Some(url)) => {
            sqlx::query(
                "INSERT INTO builtin_provider_settings (space_id, provider, base_url, created_at, \
                 updated_at) VALUES ($1, $2, $3, $4, $4)",
            )
            .bind(space_id)
            .bind(provider)
            .bind(url)
            .bind(now)
            .execute(db.pool())
            .await?;
        }
        (Some(_), Some(url)) => {
            sqlx::query(
                "UPDATE builtin_provider_settings SET base_url = $3, updated_at = $4 \
                 WHERE space_id = $1 AND provider = $2",
            )
            .bind(space_id)
            .bind(provider)
            .bind(url)
            .bind(now)
            .execute(db.pool())
            .await?;
        }
    }
    Ok(true)
}

/// Forgets the base URLs of the built-in provider whose key is the secret `env_var`, once it is
/// disconnected. Other secrets are left alone.
pub(crate) async fn forget_builtin(db: &Db, space_id: &str, env_var: &str) -> ApiResult<()> {
    let Some(builtin) = BUILTIN_PROVIDERS.iter().find(|b| b.env_var == env_var) else {
        return Ok(());
    };
    for provider in builtin.pi_ids {
        set_builtin_base_url(db, space_id, provider, None).await?;
    }
    Ok(())
}

/// Ids of the space's agents whose model uses `slug`.
async fn agents_using(db: &Db, space_id: &str, slug: &str) -> ApiResult<Vec<String>> {
    Ok(crate::agents::list(db, space_id)
        .await?
        .into_iter()
        .filter(|agent| agent.model.split_once('/').map(|(p, _)| p) == Some(slug))
        .map(|agent| agent.id)
        .collect())
}

// --- Agents -----------------------------------------------------------------------------------

/// The `models.json` and environment an agent of `space_id` running `model` needs for the space's
/// custom providers and built-in provider base URLs. `None` when the space has neither.
///
/// `secrets` is the agent's environment from the space's secrets, where endpoint keys are looked up.
pub(crate) async fn agent_config(
    db: &Db,
    space_id: &str,
    model: &str,
    secrets: &[(String, String)],
) -> ApiResult<(Option<Value>, Vec<(String, String)>)> {
    let rows = rows(db, space_id).await?;
    let base_urls = builtin_base_urls(db, space_id).await?;
    if rows.is_empty() && base_urls.is_empty() {
        return Ok((None, Vec::new()));
    }
    let (agent_provider, agent_model) = model.split_once('/').unwrap_or((model, ""));
    let mut providers = serde_json::Map::new();
    // Only the URL: pi keeps the built-in provider's API, models and key.
    for (provider, base_url) in base_urls {
        providers.insert(provider, json!({"baseUrl": base_url}));
    }
    let mut env = Vec::new();
    for row in &rows {
        let env_var = key_env_var(&row.slug);
        let mut models: Vec<String> = serde_json::from_str(&row.models).unwrap_or_default();
        // pi only knows listed models; make sure the agent's own is among them.
        if row.slug == agent_provider
            && !agent_model.is_empty()
            && !models.iter().any(|m| m == agent_model)
        {
            models.push(agent_model.to_owned());
        }
        providers.insert(
            row.slug.clone(),
            json!({
                "name": row.name,
                "baseUrl": row.base_url,
                "api": "openai-completions",
                "apiKey": format!("${env_var}"),
                "models": models.iter().map(|id| json!({"id": id, "name": id})).collect::<Vec<_>>(),
            }),
        );
        let key = match row.api_key_secret.as_deref() {
            None => None,
            Some(name) => {
                let key = secrets
                    .iter()
                    .find_map(|(found, value)| (found == name).then(|| value.clone()));
                // The agent's own endpoint must have its key; others only get a placeholder.
                if key.is_none() && row.slug == agent_provider {
                    return Err(ApiError::Unavailable(
                        "missing_key_secret",
                        format!(
                            "The key of {} is missing: the space has no secret {name}.",
                            row.name
                        ),
                    ));
                }
                key
            }
        };
        env.push((env_var, key.unwrap_or_else(|| NO_KEY.to_owned())));
    }
    Ok((Some(json!({"providers": providers})), env))
}

// --- Probing ----------------------------------------------------------------------------------

/// Lists the models an OpenAI-compatible endpoint serves (`GET {base_url}/models`).
pub(crate) async fn probe(base_url: &str, api_key: Option<&str>) -> Result<Vec<String>, String> {
    let client = crate::runtime::http_client(Some(PROBE_TIMEOUT)).map_err(|e| e.to_string())?;
    let mut request = client.get(format!("{base_url}/models"));
    if let Some(key) = api_key.filter(|key| !key.is_empty()) {
        request = request.bearer_auth(key);
    }
    let response = request
        .send()
        .await
        .map_err(|e| format!("could not reach {base_url}: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{base_url}/models answered {status}"));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("could not read {base_url}/models: {e}"))?;
    #[expect(
        clippy::map_err_ignore,
        reason = "the parser's detail means nothing to someone adding a provider"
    )]
    let body: Value = serde_json::from_slice(&bytes)
        .map_err(|_| format!("{base_url}/models did not answer with JSON"))?;
    // OpenAI: {"data": [{"id": …}]}. Some servers: {"models": [{"id" or "name": …}]}.
    let list = body
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| body.get("models").and_then(Value::as_array))
        .ok_or_else(|| format!("{base_url}/models did not list models"))?;
    let mut models: Vec<String> = list
        .iter()
        .filter_map(|model| {
            model
                .get("id")
                .and_then(Value::as_str)
                .or_else(|| model.get("name").and_then(Value::as_str))
        })
        .map(str::to_owned)
        .collect();
    models.sort();
    models.dedup();
    models.truncate(MAX_MODELS);
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_input() {
        assert_eq!(validate_slug(" ollama ").unwrap(), "ollama");
        for bad in ["", "Ollama", "1x", "a_b", "anthropic", "opencode-go"] {
            assert!(validate_slug(bad).is_err(), "{bad}");
        }
        assert_eq!(
            validate_base_url("http://localhost:11434/v1/").unwrap(),
            "http://localhost:11434/v1"
        );
        assert!(validate_base_url("file:///etc").is_err());
        assert!(validate_base_url("localhost:1234").is_err());
        assert_eq!(validate_builtin_base_url("  ").unwrap(), None);
        assert_eq!(
            validate_builtin_base_url("https://gateway.example.com/").unwrap(),
            Some("https://gateway.example.com".into())
        );
        assert!(validate_builtin_base_url("ftp://gateway.example.com").is_err());
        assert_eq!(
            validate_models(&["a".into(), " a ".into(), String::new(), "b".into()]).unwrap(),
            vec!["a", "b"]
        );
        assert!(validate_models(&["a b".into()]).is_err());
        assert_eq!(key_env_var("lm-studio"), "TUTTOFARE_PROVIDER_KEY_LM_STUDIO");
    }
}
