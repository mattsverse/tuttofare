//! The connector catalog: shared definitions of remote MCP servers that owners install by filling
//! in a few inputs.
//!
//! The catalog is one JSON document (`index.json`) fetched from a URL, by default the
//! `tuttofare-connectors` repository, and cached for [`TTL`]. Each entry is a manifest:
//!
//! ```json
//! {
//!   "id": "sentry", "name": "Sentry", "description": "…", "version": 1,
//!   "url": "https://{{region}}.sentry.io/mcp",
//!   "auth": { "kind": "headers", "headers": { "Authorization": "Bearer {{token}}" } },
//!   "inputs": {
//!     "type": "object", "required": ["token"],
//!     "properties": {
//!       "region": { "type": "string", "enum": ["us", "de"], "default": "us" },
//!       "token": { "type": "string", "format": "password" }
//!     }
//!   }
//! }
//! ```
//!
//! `inputs` is a small subset of JSON Schema: string properties with `title`, `description`,
//! `enum`, `default`, `format` (`password` or `uri`), `minLength`, `maxLength` and `examples`.
//! `{{name}}` places an input in `url` or a header value. Password inputs may only go in headers,
//! so they end up encrypted with the connector's credentials. Entries that do not follow these rules
//! are left out of the catalog with a warning, so one bad entry never hides the rest.

use std::fmt::{self, Write as _};
use std::marker::PhantomData;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value};
use utoipa::ToSchema;

use super::{AuthKind, Exposure, HeaderInput, MAX_HEADERS, RESERVED_HEADERS};
use crate::error::{ApiError, ApiResult};

/// How long a fetched catalog is used before it is fetched again.
const TTL: Duration = Duration::from_mins(10);
/// The largest index accepted.
const MAX_INDEX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_INPUTS: usize = 20;
/// The longest value an input takes, whatever its `maxLength`.
const MAX_INPUT_CHARS: usize = 4000;
/// The index format this server reads.
const SCHEMA_VERSION: u32 = 1;

// --- Manifest ---------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    schema_version: u32,
    connectors: Vec<Box<RawValue>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    id: String,
    name: String,
    description: String,
    #[serde(default)]
    homepage: Option<String>,
    version: u32,
    url: String,
    #[serde(default)]
    exposure: Exposure,
    auth: Authentication,
    #[serde(default)]
    inputs: Inputs,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Authentication {
    None,
    Headers {
        headers: Ordered<String>,
    },
    #[serde(rename = "oauth")]
    OAuth {
        #[serde(default)]
        scope: Option<String>,
        /// A client the server's operator registered for Tuttofare, when it does not let
        /// Tuttofare register itself.
        #[serde(default)]
        client_id: Option<String>,
    },
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Inputs {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    required: Vec<String>,
    #[serde(default)]
    properties: Ordered<Property>,
    #[serde(rename = "additionalProperties", default)]
    additional_properties: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Property {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(rename = "enum", default)]
    options: Option<Vec<String>>,
    #[serde(default)]
    default: Option<String>,
    #[serde(default)]
    format: Option<InputFormat>,
    #[serde(default)]
    min_length: Option<usize>,
    #[serde(default)]
    max_length: Option<usize>,
    #[serde(default)]
    examples: Option<Vec<String>>,
}

/// What an input holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum InputFormat {
    /// A secret, such as an API key: typed hidden and stored encrypted.
    Password,
    /// An `http(s)` URL, such as a self-hosted server's address.
    Uri,
}

/// A JSON object whose keys keep the order they were written in, which the form follows.
#[derive(Debug, Clone)]
struct Ordered<T>(Vec<(String, T)>);

impl<T> Default for Ordered<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Ordered<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OrderedVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for OrderedVisitor<T> {
            type Value = Ordered<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries: Vec<(String, T)> = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, T>()? {
                    if entries.iter().any(|(other, _)| *other == key) {
                        return Err(A::Error::custom(format!("`{key}` is listed twice")));
                    }
                    entries.push((key, value));
                }
                Ok(Ordered(entries))
            }
        }

        deserializer.deserialize_map(OrderedVisitor(PhantomData))
    }
}

// --- Templates --------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part<'a> {
    Text(&'a str),
    Input(&'a str),
}

/// Splits `template` into text and `{{input}}` placeholders.
fn parts(template: &str) -> Result<Vec<Part<'_>>, String> {
    let mut parts = Vec::new();
    let mut rest = template;
    while let Some((text, after)) = rest.split_once("{{") {
        let (name, tail) = after
            .split_once("}}")
            .ok_or_else(|| format!("`{template}` opens a `{{{{` it never closes"))?;
        if text.contains("}}") {
            return Err(format!("`{template}` closes a `}}}}` it never opened"));
        }
        if !valid_input_name(name) {
            return Err(format!(
                "`{{{{{name}}}}}` in `{template}` is not an input name"
            ));
        }
        if !text.is_empty() {
            parts.push(Part::Text(text));
        }
        parts.push(Part::Input(name));
        rest = tail;
    }
    if rest.contains("}}") {
        return Err(format!("`{template}` closes a `}}}}` it never opened"));
    }
    if !rest.is_empty() {
        parts.push(Part::Text(rest));
    }
    Ok(parts)
}

/// Lower-case letters, digits and `_`, starting with a letter, as in `api_key`.
fn valid_input_name(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Percent-encodes everything but RFC 3986's unreserved characters, so an input stays one piece
/// of the URL (a host label, a path segment or a query value) whatever it holds.
fn encode_url_part(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            let _infallible = write!(out, "%{byte:02X}");
        }
    }
    out
}

// --- Validation -------------------------------------------------------------------------------

impl Manifest {
    fn property(&self, name: &str) -> Option<&Property> {
        self.inputs
            .properties
            .0
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, property)| property)
    }

    /// Why the manifest cannot be offered, if it cannot.
    fn validate(&self) -> Result<(), String> {
        super::validate_slug(&self.id).map_err(|error| error.to_string())?;
        super::validate_name(&self.name).map_err(|error| error.to_string())?;
        super::validate_description(&self.description).map_err(|error| error.to_string())?;
        if self.version == 0 {
            return Err("`version` starts at 1".into());
        }
        if let Some(homepage) = &self.homepage {
            super::validate_url(homepage).map_err(|_invalid| "`homepage` is not an http(s) URL")?;
        }
        self.validate_inputs()?;

        let mut used: Vec<&str> = Vec::new();
        let url = parts(&self.url)?;
        let starts_well = match url.first() {
            Some(Part::Text(text)) => text.starts_with("https://") || text.starts_with("http://"),
            Some(Part::Input(name)) => self
                .property(name)
                .is_some_and(|property| property.format == Some(InputFormat::Uri)),
            None => false,
        };
        if !starts_well {
            return Err("`url` must start with https:// or with a `uri` input".into());
        }
        for part in &url {
            if let Part::Input(name) = part {
                let property = self
                    .property(name)
                    .ok_or_else(|| format!("`url` uses `{name}`, which is not an input"))?;
                if property.format == Some(InputFormat::Password) {
                    return Err(format!(
                        "`{name}` is a password, so it may only go in a header"
                    ));
                }
                used.push(name);
            }
        }

        match &self.auth {
            Authentication::None => {}
            Authentication::Headers { headers } => {
                if headers.0.is_empty() || headers.0.len() > MAX_HEADERS {
                    return Err(format!("send 1 to {MAX_HEADERS} headers"));
                }
                for (name, template) in &headers.0 {
                    if reqwest::header::HeaderName::from_bytes(name.as_bytes()).is_err()
                        || RESERVED_HEADERS.contains(&name.to_ascii_lowercase().as_str())
                    {
                        return Err(format!("`{name}` cannot be sent as a header"));
                    }
                    for part in parts(template)? {
                        if let Part::Input(input) = part {
                            if self.property(input).is_none() {
                                return Err(format!(
                                    "{name} uses `{input}`, which is not an input"
                                ));
                            }
                            used.push(input);
                        }
                    }
                }
            }
            Authentication::OAuth { scope, client_id } => {
                super::validate_scope(scope.as_deref()).map_err(|error| error.to_string())?;
                super::validate_client_id(client_id.as_deref())
                    .map_err(|error| error.to_string())?;
            }
        }

        for (name, _) in &self.inputs.properties.0 {
            if !used.contains(&name.as_str()) {
                return Err(format!("the input `{name}` is never used"));
            }
        }
        Ok(())
    }

    fn validate_inputs(&self) -> Result<(), String> {
        let inputs = &self.inputs;
        if inputs.kind.as_deref().is_some_and(|kind| kind != "object") {
            return Err("`inputs` must be of type object".into());
        }
        if inputs.additional_properties == Some(true) {
            return Err("`inputs` cannot allow additional properties".into());
        }
        if inputs.properties.0.len() > MAX_INPUTS {
            return Err(format!("ask for at most {MAX_INPUTS} inputs"));
        }
        for name in &inputs.required {
            if self.property(name).is_none() {
                return Err(format!("`{name}` is required but not an input"));
            }
        }
        for (name, property) in &inputs.properties.0 {
            if !valid_input_name(name) {
                return Err(format!(
                    "`{name}`: name inputs with lower-case letters, digits and _"
                ));
            }
            if property.kind != "string" {
                return Err(format!("`{name}`: inputs are strings"));
            }
            if let Some(options) = &property.options {
                if options.is_empty() {
                    return Err(format!("`{name}`: `enum` lists no values"));
                }
                if property.format.is_some() {
                    return Err(format!("`{name}`: an `enum` takes no `format`"));
                }
                if let Some(default) = &property.default
                    && !options.contains(default)
                {
                    return Err(format!("`{name}`: the default is not one of `enum`"));
                }
            }
            if property.format == Some(InputFormat::Password) && property.default.is_some() {
                return Err(format!("`{name}`: a password has no default"));
            }
            if let (Some(min), Some(max)) = (property.min_length, property.max_length)
                && min > max
            {
                return Err(format!("`{name}`: `minLength` is above `maxLength`"));
            }
        }
        Ok(())
    }

    /// Each input's value: what the owner entered, else its default, else empty.
    fn values(&self, inputs: &Map<String, Value>) -> ApiResult<Vec<(String, String)>> {
        if let Some(unknown) = inputs.keys().find(|key| self.property(key).is_none()) {
            return Err(ApiError::BadRequest(
                "unknown_input",
                format!("{} takes no input `{unknown}`.", self.name),
            ));
        }
        let mut values = Vec::new();
        for (name, property) in &self.inputs.properties.0 {
            let title = property.title.as_deref().unwrap_or(name);
            let value = match inputs.get(name) {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(value)) => value.trim().to_owned(),
                Some(_) => return Err(invalid_input(format!("{title} must be text."))),
            };
            let value = if value.is_empty() {
                if self.inputs.required.contains(name) {
                    return Err(ApiError::BadRequest(
                        "missing_input",
                        format!("Enter {title}."),
                    ));
                }
                property.default.clone().unwrap_or_default()
            } else {
                value
            };
            if !value.is_empty() {
                check_value(title, property, &value)?;
            }
            values.push((name.clone(), value));
        }
        Ok(values)
    }

    /// The connector this entry makes with `inputs`, which are checked against the entry.
    pub(super) fn render(&self, inputs: &Map<String, Value>) -> ApiResult<Rendered> {
        let values = self.values(inputs)?;
        let value = |name: &str| {
            values
                .iter()
                .find(|(key, _)| key == name)
                .map_or("", |(_, value)| value.as_str())
        };
        let fill = |template: &str, url: bool| -> ApiResult<Option<String>> {
            let parts = parts(template).map_err(ApiError::Internal)?;
            let mut out = String::new();
            for part in parts {
                match part {
                    Part::Text(text) => out.push_str(text),
                    // A header is only sent when every input it uses has a value.
                    Part::Input(name) if value(name).is_empty() && !url => return Ok(None),
                    Part::Input(name) => {
                        let is_uri = self
                            .property(name)
                            .is_some_and(|property| property.format == Some(InputFormat::Uri));
                        if !url {
                            out.push_str(value(name));
                        } else if is_uri {
                            out.push_str(value(name).trim_end_matches('/'));
                        } else {
                            let encoded = encode_url_part(value(name));
                            // URLs resolve `.` and `..` segments (`%2E` too), which would move
                            // the input out of its place.
                            if matches!(encoded.as_str(), "." | "..") {
                                let title = self
                                    .property(name)
                                    .and_then(|property| property.title.as_deref())
                                    .unwrap_or(name);
                                return Err(invalid_input(format!(
                                    "{title} cannot be `{encoded}`."
                                )));
                            }
                            out.push_str(&encoded);
                        }
                    }
                }
            }
            Ok(Some(out))
        };

        let url = fill(&self.url, true)?.unwrap_or_default();
        let url = super::validate_url(&url).map_err(|_invalid| {
            invalid_input(format!(
                "Those inputs make `{url}`, which is not a server URL."
            ))
        })?;
        let mut rendered = Rendered {
            url,
            exposure: self.exposure,
            auth_kind: AuthKind::None,
            headers: None,
            oauth_client_id: None,
            oauth_scope: None,
        };
        match &self.auth {
            Authentication::None => {}
            Authentication::Headers { headers } => {
                let mut sent = Vec::new();
                for (name, template) in &headers.0 {
                    if let Some(value) = fill(template, false)? {
                        sent.push(HeaderInput {
                            name: name.clone(),
                            value: Some(value),
                        });
                    }
                }
                // Only optional inputs go in the headers and none was given, such as a key that
                // merely raises a rate limit: the server is used without credentials.
                if !sent.is_empty() {
                    rendered.auth_kind = AuthKind::Headers;
                    rendered.headers = Some(sent);
                }
            }
            Authentication::OAuth { scope, client_id } => {
                rendered.auth_kind = AuthKind::OAuth;
                rendered.oauth_scope.clone_from(scope);
                rendered.oauth_client_id.clone_from(client_id);
            }
        }
        Ok(rendered)
    }

    fn view(&self) -> CatalogEntry {
        let (auth_kind, header_names, oauth_scope) = match &self.auth {
            Authentication::None => (AuthKind::None, Vec::new(), None),
            Authentication::Headers { headers } => (
                AuthKind::Headers,
                headers.0.iter().map(|(name, _)| name.clone()).collect(),
                None,
            ),
            Authentication::OAuth { scope, .. } => (AuthKind::OAuth, Vec::new(), scope.clone()),
        };
        CatalogEntry {
            id: self.id.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            homepage: self.homepage.clone(),
            version: self.version,
            url: self.url.clone(),
            exposure: self.exposure,
            auth_kind,
            header_names,
            oauth_scope,
            inputs: self
                .inputs
                .properties
                .0
                .iter()
                .map(|(name, property)| CatalogInput {
                    name: name.clone(),
                    title: property.title.clone().unwrap_or_else(|| name.clone()),
                    description: property.description.clone(),
                    required: self.inputs.required.contains(name),
                    format: property.format,
                    options: property.options.clone().unwrap_or_default(),
                    default: property.default.clone(),
                    placeholder: property
                        .examples
                        .as_ref()
                        .and_then(|examples| examples.first().cloned()),
                    min_length: property.min_length,
                    max_length: property.max_length,
                })
                .collect(),
        }
    }
}

// --- Installing -------------------------------------------------------------------------------

/// A catalog entry made concrete with an owner's inputs: what a connector is created from.
#[derive(Debug)]
pub(super) struct Rendered {
    pub url: String,
    pub exposure: Exposure,
    pub auth_kind: AuthKind,
    pub headers: Option<Vec<HeaderInput>>,
    pub oauth_client_id: Option<String>,
    pub oauth_scope: Option<String>,
}

const fn invalid_input(message: String) -> ApiError {
    ApiError::BadRequest("invalid_input", message)
}

fn check_value(title: &str, property: &Property, value: &str) -> ApiResult<()> {
    let chars = value.chars().count();
    if value.chars().any(char::is_control) {
        return Err(invalid_input(format!("Enter {title} on one line.")));
    }
    if chars
        > property
            .max_length
            .unwrap_or(MAX_INPUT_CHARS)
            .min(MAX_INPUT_CHARS)
    {
        return Err(invalid_input(format!("{title} is too long.")));
    }
    if property.min_length.is_some_and(|min| chars < min) {
        return Err(invalid_input(format!("{title} is too short.")));
    }
    if let Some(options) = &property.options
        && !options.iter().any(|option| option == value)
    {
        return Err(invalid_input(format!(
            "Choose {title} from: {}.",
            options.join(", ")
        )));
    }
    if property.format == Some(InputFormat::Uri) && super::validate_url(value).is_err() {
        return Err(invalid_input(format!("{title} must be an http(s) URL.")));
    }
    Ok(())
}

// --- What the API returns ---------------------------------------------------------------------

/// A connector anyone can install from the catalog.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CatalogEntry {
    /// Also the connector id it is installed with, unless the owner picks another.
    pub id: String,
    pub name: String,
    pub description: String,
    pub homepage: Option<String>,
    /// Goes up when the entry changes.
    pub version: u32,
    /// The server URL, with `{{input}}` where inputs go.
    pub url: String,
    pub exposure: Exposure,
    pub auth_kind: AuthKind,
    /// `headers`: the headers it sends.
    pub header_names: Vec<String>,
    /// `oauth`: the scopes it asks for.
    pub oauth_scope: Option<String>,
    /// What the owner fills in, in order.
    pub inputs: Vec<CatalogInput>,
}

/// One value an entry asks for when it is installed.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CatalogInput {
    /// The key to send it under in `inputs`.
    pub name: String,
    pub title: String,
    pub description: Option<String>,
    pub required: bool,
    pub format: Option<InputFormat>,
    /// When set, the value must be one of these.
    pub options: Vec<String>,
    pub default: Option<String>,
    pub placeholder: Option<String>,
    pub min_length: Option<usize>,
    pub max_length: Option<usize>,
}

/// An entry that passed validation.
#[derive(Debug, Clone)]
pub(super) struct Entry {
    manifest: Manifest,
    pub view: CatalogEntry,
}

impl Entry {
    pub(super) fn render(&self, inputs: &Map<String, Value>) -> ApiResult<Rendered> {
        self.manifest.render(inputs)
    }
}

/// The valid entries of an index, in its order. Invalid entries are logged and left out.
fn parse_index(text: &str) -> Result<Vec<Entry>, String> {
    let index: Index = serde_json::from_str(text).map_err(|error| error.to_string())?;
    if index.schema_version != SCHEMA_VERSION {
        return Err(format!(
            "the index is format {}; this server reads format {SCHEMA_VERSION}",
            index.schema_version
        ));
    }
    let mut entries: Vec<Entry> = Vec::new();
    for (position, raw) in index.connectors.iter().enumerate() {
        let manifest = serde_json::from_str::<Manifest>(raw.get())
            .map_err(|error| error.to_string())
            .and_then(|manifest| manifest.validate().map(|()| manifest));
        match manifest {
            Ok(manifest) if entries.iter().any(|entry| entry.view.id == manifest.id) => {
                tracing::warn!(id = %manifest.id, "the catalog lists a connector twice; using the first");
            }
            Ok(manifest) => entries.push(Entry {
                view: manifest.view(),
                manifest,
            }),
            Err(reason) => {
                tracing::warn!(position, %reason, "left an invalid entry out of the connector catalog");
            }
        }
    }
    Ok(entries)
}

// --- Fetching ---------------------------------------------------------------------------------

/// The catalog as last fetched.
#[derive(Default)]
pub(super) struct Cache {
    /// Where the index is fetched from. Unset or empty: no catalog.
    url: OnceLock<String>,
    fetched: tokio::sync::Mutex<Option<(Instant, Arc<[Entry]>)>>,
}

impl Cache {
    pub(super) fn set_url(&self, url: &str) {
        if self.url.set(url.trim().to_owned()).is_err() {
            tracing::debug!("the connector catalog URL was already set");
        }
    }

    /// The catalog, fetched again once [`TTL`] has passed. When a fetch fails, the last catalog
    /// fetched is used, if any.
    pub(super) async fn entries(&self, http: &reqwest::Client) -> ApiResult<Arc<[Entry]>> {
        let Some(url) = self.url.get().filter(|url| !url.is_empty()) else {
            return Ok(Arc::default());
        };
        // Held across the fetch, so concurrent requests share one.
        let mut fetched = self.fetched.lock().await;
        if let Some((at, entries)) = fetched.as_ref()
            && at.elapsed() < TTL
        {
            return Ok(Arc::clone(entries));
        }
        match fetch(http, url).await {
            Ok(entries) => {
                let entries: Arc<[Entry]> = entries.into();
                *fetched = Some((Instant::now(), Arc::clone(&entries)));
                Ok(entries)
            }
            Err(reason) => {
                tracing::warn!(%url, %reason, "could not fetch the connector catalog");
                fetched.as_ref().map_or_else(
                    || {
                        Err(ApiError::Unavailable(
                            "catalog_unavailable",
                            "The connector catalog could not be fetched. Try again later.".into(),
                        ))
                    },
                    |(_, entries)| Ok(Arc::clone(entries)),
                )
            }
        }
    }
}

async fn fetch(http: &reqwest::Client, url: &str) -> Result<Vec<Entry>, String> {
    let response = http
        .get(url)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| error.to_string())?;
    if response
        .content_length()
        .is_some_and(|length| length > MAX_INDEX_BYTES)
    {
        return Err("the index is too large".into());
    }
    let body = response.bytes().await.map_err(|error| error.to_string())?;
    if u64::try_from(body.len()).is_ok_and(|length| length > MAX_INDEX_BYTES) {
        return Err("the index is too large".into());
    }
    let text = std::str::from_utf8(&body).map_err(|error| error.to_string())?;
    parse_index(text)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn index(connectors: &[Value]) -> String {
        json!({ "schema_version": 1, "connectors": connectors }).to_string()
    }

    fn sentry() -> Value {
        json!({
            "id": "sentry",
            "name": "Sentry",
            "description": "Issues and events.",
            "version": 2,
            "url": "https://{{region}}.sentry.io/mcp",
            "exposure": "deferred",
            "auth": { "kind": "headers", "headers": { "Authorization": "Bearer {{token}}", "X-Org": "{{org}}" } },
            "inputs": {
                "type": "object",
                "required": ["token"],
                "properties": {
                    "token": { "type": "string", "title": "Auth token", "format": "password", "minLength": 4 },
                    "region": { "type": "string", "enum": ["us", "de"], "default": "us" },
                    "org": { "type": "string", "examples": ["acme"] }
                }
            }
        })
    }

    fn entry(manifest: Value) -> Entry {
        let entries = parse_index(&index(&[manifest])).unwrap();
        assert_eq!(entries.len(), 1, "the manifest is valid");
        entries.into_iter().next().unwrap()
    }

    fn inputs(value: &Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn keeps_input_order_and_describes_entries() {
        // `json!` sorts keys, so the order is checked on text as it comes from the index.
        let text = r#"{"schema_version": 1, "connectors": [{
            "id": "sentry", "name": "Sentry", "description": "Issues and events.", "version": 2,
            "url": "https://{{region}}.sentry.io/mcp",
            "auth": { "kind": "headers", "headers": { "Authorization": "Bearer {{token}}", "X-Org": "{{org}}" } },
            "inputs": { "type": "object", "required": ["token"], "properties": {
                "token": { "type": "string", "title": "Auth token", "format": "password" },
                "region": { "type": "string", "enum": ["us", "de"], "default": "us" },
                "org": { "type": "string", "examples": ["acme"] }
            } }
        }]}"#;
        let view = parse_index(text).unwrap().remove(0).view;
        let names: Vec<_> = view
            .inputs
            .iter()
            .map(|input| input.name.as_str())
            .collect();
        assert_eq!(names, ["token", "region", "org"]);
        assert_eq!(view.header_names, ["Authorization", "X-Org"]);
        assert_eq!(view.auth_kind, AuthKind::Headers);
        assert!(view.inputs[0].required);
        assert_eq!(view.inputs[0].title, "Auth token");
        assert_eq!(view.inputs[1].options, ["us", "de"]);
        assert_eq!(view.inputs[2].placeholder.as_deref(), Some("acme"));
    }

    #[test]
    fn renders_url_and_headers() {
        let entry = entry(sentry());
        let rendered = entry
            .render(&inputs(&json!({ "token": " sntrys_1 ", "region": "de" })))
            .unwrap();
        assert_eq!(rendered.url, "https://de.sentry.io/mcp");
        assert_eq!(rendered.exposure, Exposure::Deferred);
        let headers = rendered.headers.unwrap();
        // X-Org uses an input left empty, so it is not sent.
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].value.as_deref(), Some("Bearer sntrys_1"));

        let defaults = entry.render(&inputs(&json!({ "token": "abcd" }))).unwrap();
        assert_eq!(defaults.url, "https://us.sentry.io/mcp");
    }

    #[test]
    fn checks_inputs() {
        let entry = entry(sentry());
        let code = |value: Value| match entry.render(&inputs(&value)) {
            Err(ApiError::BadRequest(code, _)) => code,
            other => panic!("expected a bad request, got {other:?}"),
        };
        assert_eq!(code(json!({})), "missing_input");
        assert_eq!(code(json!({ "token": "  " })), "missing_input");
        assert_eq!(code(json!({ "token": "abc" })), "invalid_input");
        assert_eq!(
            code(json!({ "token": "abcd", "region": "eu" })),
            "invalid_input"
        );
        assert_eq!(code(json!({ "token": "ab\ncd" })), "invalid_input");
        assert_eq!(code(json!({ "token": 42 })), "invalid_input");
        assert_eq!(
            code(json!({ "token": "abcd", "other": "x" })),
            "unknown_input"
        );
    }

    #[test]
    fn keeps_inputs_inside_their_url_part() {
        let mut manifest = sentry();
        manifest["inputs"]["properties"]["region"] = json!({ "type": "string" });
        let in_host = entry(manifest);
        // Encoded, `/` and `?` cannot end the host early, and the result is no host at all.
        let error = in_host
            .render(&inputs(
                &json!({ "token": "abcd", "region": "evil.com/x?" }),
            ))
            .unwrap_err();
        assert!(matches!(error, ApiError::BadRequest("invalid_input", _)));
        let mut manifest = sentry();
        manifest["url"] = json!("https://mcp.example.com/{{region}}/mcp");
        manifest["inputs"]["properties"]["region"] = json!({ "type": "string" });
        let rendered = entry(manifest)
            .render(&inputs(&json!({ "token": "abcd", "region": "../a b?x" })))
            .unwrap();
        assert_eq!(rendered.url, "https://mcp.example.com/..%2Fa%20b%3Fx/mcp");
    }

    #[test]
    fn optional_headers_left_empty_mean_no_credentials() {
        let entry = entry(json!({
            "id": "docs", "name": "Docs", "description": "", "version": 1,
            "url": "https://mcp.example.com/mcp",
            "auth": { "kind": "headers", "headers": { "X-Key": "{{api_key}}" } },
            "inputs": { "properties": { "api_key": { "type": "string", "format": "password" } } }
        }));
        let rendered = entry.render(&Map::new()).unwrap();
        assert_eq!(rendered.auth_kind, AuthKind::None);
        assert!(rendered.headers.is_none());
        let rendered = entry.render(&inputs(&json!({ "api_key": "k" }))).unwrap();
        assert_eq!(rendered.auth_kind, AuthKind::Headers);
    }

    #[test]
    fn uri_inputs_supply_a_base_url() {
        let entry = entry(json!({
            "id": "gitlab", "name": "GitLab", "description": "", "version": 1,
            "url": "{{base_url}}/api/v4/mcp",
            "auth": { "kind": "oauth", "scope": "api" },
            "inputs": { "required": ["base_url"], "properties": {
                "base_url": { "type": "string", "format": "uri", "default": "https://gitlab.com" }
            } }
        }));
        let rendered = entry
            .render(&inputs(&json!({ "base_url": "https://git.example.com/" })))
            .unwrap();
        assert_eq!(rendered.url, "https://git.example.com/api/v4/mcp");
        assert_eq!(rendered.auth_kind, AuthKind::OAuth);
        assert_eq!(rendered.oauth_scope.as_deref(), Some("api"));
        assert!(
            entry
                .render(&inputs(&json!({ "base_url": "ftp://x" })))
                .is_err()
        );
    }

    #[test]
    fn leaves_invalid_entries_out() {
        let mut bad = Vec::new();
        let mut with = |path: &[&str], value: Value| {
            let mut manifest = sentry();
            let mut at = &mut manifest;
            for key in &path[..path.len() - 1] {
                at = &mut at[*key];
            }
            at[path[path.len() - 1]] = value;
            bad.push(manifest);
        };
        // A secret in the URL, an undeclared input, an unknown keyword, a pattern (unsupported),
        // a URL that does not start with a scheme, an unused input, a reserved header.
        with(&["url"], json!("https://{{token}}.sentry.io/mcp"));
        with(&["url"], json!("https://{{nope}}.sentry.io/mcp"));
        with(&["surprise"], json!(true));
        with(&["inputs", "properties", "token", "pattern"], json!("^s"));
        with(&["url"], json!("{{region}}/mcp"));
        with(
            &["inputs", "properties", "unused"],
            json!({ "type": "string" }),
        );
        with(&["auth", "headers", "Host"], json!("x"));
        with(&["auth", "headers", "X-Org"], json!("{{org"));
        with(&["version"], json!(0));
        with(&["id"], json!("Not An Id"));
        let count = bad.len();
        let mut all = bad;
        all.push(sentry());
        let entries = parse_index(&index(&all)).unwrap();
        assert_eq!(entries.len(), 1, "{count} invalid entries are left out");
        assert!(
            parse_index(&json!({ "schema_version": 2, "connectors": [] }).to_string()).is_err()
        );
    }

    #[test]
    fn splits_templates() {
        assert_eq!(
            parts("a{{b}}c").unwrap(),
            [Part::Text("a"), Part::Input("b"), Part::Text("c")]
        );
        assert!(parts("a{{b").is_err());
        assert!(parts("a}}").is_err());
        assert!(parts("a}}{{b}}").is_err());
        assert!(parts("{{B}}").is_err());
        assert_eq!(encode_url_part("a b/ü"), "a%20b%2F%C3%BC");
    }

    /// Text made mostly of what has a meaning in URLs and templates, or any text at all.
    fn tricky(pieces: Vec<&'static str>) -> impl Strategy<Value = String> {
        prop_oneof![
            prop::collection::vec(prop::sample::select(pieces), 0..8)
                .prop_map(|pieces| pieces.concat()),
            any::<String>(),
        ]
    }

    fn url_text() -> impl Strategy<Value = String> {
        tricky(vec![
            ".", "..", "/", "\\", "?", "#", "&", "=", "%", "%2e", "%2F", "@", ":", " ", "a", "ü",
        ])
    }

    fn percent_decode(text: &str) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let mut bytes = text.bytes();
        while let Some(byte) = bytes.next() {
            if byte == b'%' {
                let hex = [bytes.next()?, bytes.next()?];
                out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
            } else {
                out.push(byte);
            }
        }
        Some(out)
    }

    /// An entry whose URL is `url`, with optional text inputs `tenant` and `org`.
    fn with_url(url: &str) -> Entry {
        entry(json!({
            "id": "example", "name": "Example", "description": "", "version": 1,
            "url": url,
            "auth": { "kind": "none" },
            "inputs": { "properties": {
                "tenant": { "type": "string" },
                "org": { "type": "string" }
            } }
        }))
    }

    use proptest::prelude::*;

    proptest! {
        #[test]
        fn encoded_parts_hold_only_unreserved_characters(value in url_text()) {
            let encoded = encode_url_part(&value);
            prop_assert!(encoded.bytes().all(|byte| byte.is_ascii_alphanumeric()
                || b"-._~%".contains(&byte)));
            prop_assert_eq!(percent_decode(&encoded), Some(value.into_bytes()));
        }

        #[test]
        fn templates_split_into_what_they_hold(
            template in tricky(vec!["{{", "}}", "}", "a", "B"]),
        ) {
            let Ok(parts) = parts(&template) else { return Ok(()) };
            let mut joined = String::new();
            for part in parts {
                match part {
                    Part::Text(text) => {
                        prop_assert!(!text.contains("{{") && !text.contains("}}"), "{text}");
                        joined.push_str(text);
                    }
                    Part::Input(name) => {
                        joined.push_str("{{");
                        joined.push_str(name);
                        joined.push_str("}}");
                    }
                }
            }
            prop_assert_eq!(joined, template);
        }

        /// Whatever an input holds, it stays one path segment or one query value.
        #[test]
        fn inputs_stay_inside_their_url_part(tenant in url_text(), org in url_text()) {
            let entry = with_url("https://mcp.example.com/{{tenant}}/mcp?org={{org}}");
            let rendered = entry.render(&inputs(&json!({ "tenant": tenant, "org": org })));
            if [tenant.trim(), org.trim()].iter().any(|value| matches!(*value, "." | "..")) {
                prop_assert!(rendered.is_err(), "a dot segment is refused");
            }
            let Ok(rendered) = rendered else { return Ok(()) };
            let url = reqwest::Url::parse(&rendered.url).unwrap();
            prop_assert_eq!(url.host_str(), Some("mcp.example.com"));
            let segments: Vec<_> = url.path_segments().unwrap().collect();
            let tenant = encode_url_part(tenant.trim());
            prop_assert_eq!(segments, [tenant.as_str(), "mcp"]);
            let query: Vec<_> = url.query_pairs().into_owned().collect();
            prop_assert_eq!(query, [("org".to_owned(), org.trim().to_owned())]);
        }

        /// An input in the host stays inside it.
        #[test]
        fn inputs_stay_inside_the_host(tenant in url_text()) {
            let entry = with_url("https://{{tenant}}.example.com/mcp?org={{org}}");
            let Ok(rendered) = entry.render(&inputs(&json!({ "tenant": tenant }))) else {
                return Ok(());
            };
            let url = reqwest::Url::parse(&rendered.url).unwrap();
            prop_assert!(url.host_str().unwrap().ends_with(".example.com"), "{url}");
            prop_assert_eq!(url.path(), "/mcp");
            prop_assert_eq!(url.username(), "");
            prop_assert_eq!(url.port(), None);
        }
    }
}
