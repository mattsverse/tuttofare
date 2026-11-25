//! Just enough of an MCP client (streamable HTTP) to check a connector (list its tools) and to call
//! one tool for a watch trigger. Agents use pi's own client through [`super::proxy`].

use std::time::Duration;

use reqwest::StatusCode;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

const TIMEOUT: Duration = Duration::from_secs(20);
const PROTOCOL_VERSION: &str = "2025-06-18";
const SESSION_HEADER: &str = "mcp-session-id";
const VERSION_HEADER: &str = "mcp-protocol-version";
/// The most of one answer read, and of tool pages followed.
const MAX_BODY: usize = 4 * 1024 * 1024;
const MAX_PAGES: usize = 20;

/// A tool the server offers.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(super) struct Tool {
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error("the server refused the credentials")]
    Unauthorized,
    #[error("{0}")]
    Other(String),
}

pub(super) fn initialize_request(id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "tuttofare", "version": env!("CARGO_PKG_VERSION")},
        },
    })
}

struct Session<'a> {
    http: &'a reqwest::Client,
    url: &'a str,
    headers: &'a [(String, String)],
    id: Option<String>,
    version: Option<String>,
}

impl Session<'_> {
    async fn post(&mut self, message: &Value) -> Result<Option<Value>, Error> {
        let mut request = self
            .http
            .post(self.url)
            .timeout(TIMEOUT)
            .header(ACCEPT, "application/json, text/event-stream")
            .json(message);
        for (name, value) in self.headers {
            request = request.header(name, value);
        }
        if let Some(id) = &self.id {
            request = request.header(SESSION_HEADER, id);
        }
        if let Some(version) = &self.version {
            request = request.header(VERSION_HEADER, version);
        }
        let response = request
            .send()
            .await
            .map_err(|e| Error::Other(format!("Could not reach {}: {e}", self.url)))?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(Error::Unauthorized);
        }
        if !status.is_success() {
            return Err(Error::Other(format!("{} answered {status}.", self.url)));
        }
        if let Some(id) = response
            .headers()
            .get(SESSION_HEADER)
            .and_then(|v| v.to_str().ok())
        {
            self.id = Some(id.to_owned());
        }
        let Some(request_id) = message.get("id") else {
            return Ok(None);
        };
        let event_stream = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/event-stream"));
        let answer = if event_stream {
            read_events(response, request_id).await?
        } else {
            let bytes = response
                .bytes()
                .await
                .map_err(|e| Error::Other(format!("Could not read the answer: {e}")))?;
            serde_json::from_slice(&bytes).map_err(|error| {
                Error::Other(format!("{} did not answer with MCP: {error}", self.url))
            })?
        };
        if let Some(error) = answer.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(Error::Other(format!(
                "The server answered with an error: {message}"
            )));
        }
        Ok(answer.get("result").cloned())
    }
}

/// Reads server-sent events until the answer to `request_id` arrives.
async fn read_events(mut response: reqwest::Response, request_id: &Value) -> Result<Value, Error> {
    let mut buffer = String::new();
    let mut read = 0;
    loop {
        let chunk = response
            .chunk()
            .await
            .map_err(|e| Error::Other(format!("Could not read the answer: {e}")))?;
        let Some(chunk) = chunk else {
            return Err(Error::Other(
                "The server closed the stream without answering.".into(),
            ));
        };
        read += chunk.len();
        if read > MAX_BODY {
            return Err(Error::Other("The server's answer is too large.".into()));
        }
        buffer.push_str(&String::from_utf8_lossy(&chunk).replace("\r\n", "\n"));
        while let Some(end) = buffer.find("\n\n") {
            let event: String = buffer.drain(..end + 2).collect();
            let data: Vec<&str> = event
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(|data| data.strip_prefix(' ').unwrap_or(data))
                .collect();
            if let Ok(message) = serde_json::from_str::<Value>(&data.join("\n"))
                && message.get("id") == Some(request_id)
                && (message.get("result").is_some() || message.get("error").is_some())
            {
                return Ok(message);
            }
        }
    }
}

impl<'a> Session<'a> {
    /// Starts a session with the server.
    async fn open(
        http: &'a reqwest::Client,
        url: &'a str,
        headers: &'a [(String, String)],
    ) -> Result<Self, Error> {
        let mut session = Session {
            http,
            url,
            headers,
            id: None,
            version: None,
        };
        let initialized = session
            .post(&initialize_request(1))
            .await?
            .ok_or_else(|| Error::Other("The server did not start a session.".into()))?;
        session.version = Some(
            initialized
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSION)
                .to_owned(),
        );
        session
            .post(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await?;
        Ok(session)
    }

    /// Ends the session. A courtesy: servers expire them anyway.
    async fn close(self) {
        let Some(id) = &self.id else { return };
        let mut request = self
            .http
            .delete(self.url)
            .timeout(TIMEOUT)
            .header(SESSION_HEADER, id);
        for (name, value) in self.headers {
            request = request.header(name, value);
        }
        if let Err(error) = request.send().await {
            tracing::debug!(%error, "could not end the MCP session");
        }
    }
}

/// Starts a session with the server and lists its tools.
pub(super) async fn list_tools(
    http: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
) -> Result<Vec<Tool>, Error> {
    let mut session = Session::open(http, url, headers).await?;
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    for page in 0..MAX_PAGES {
        let params = cursor
            .as_ref()
            .map_or_else(|| json!({}), |c| json!({"cursor": c}));
        let result = session
            .post(&json!({"jsonrpc": "2.0", "id": page + 2, "method": "tools/list", "params": params}))
            .await?
            .unwrap_or_default();
        for tool in result
            .get("tools")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(name) = tool.get("name").and_then(Value::as_str) {
                tools.push(Tool {
                    name: name.to_owned(),
                    description: tool
                        .get("description")
                        .and_then(Value::as_str)
                        .map(|d| d.lines().next().unwrap_or_default().to_owned()),
                });
            }
        }
        cursor = result
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }

    session.close().await;
    Ok(tools)
}

/// Calls one tool and returns what it answered: its structured content when it has some, otherwise
/// its text content (parsed as JSON when it is JSON).
pub(super) async fn call_tool(
    http: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    name: &str,
    arguments: &Value,
) -> Result<Value, Error> {
    let mut session = Session::open(http, url, headers).await?;
    let result = session
        .post(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments},
        }))
        .await;
    session.close().await;
    let result = result?.unwrap_or_default();
    let text = tool_text(&result);
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        return Err(Error::Other(format!("The tool `{name}` failed: {text}")));
    }
    if let Some(structured) = result.get("structuredContent") {
        return Ok(structured.clone());
    }
    Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

/// The text parts of a tool result, joined.
fn tool_text(result: &Value) -> String {
    result
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}
