//! Slack apps over Socket Mode (a WebSocket the server opens with the app-level token), answered
//! with `chat.postMessage` and the bot token. Only direct messages to the app are read (the
//! `message.im` event).

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use super::{Api, BotInfo, Credentials, Inbound, Sink, describe};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// A Web API answer: `ok`, then the method's fields, or `error`.
#[derive(Deserialize)]
struct Answer {
    ok: bool,
    error: Option<String>,
    needed: Option<String>,
    #[serde(flatten)]
    fields: Value,
}

#[derive(Deserialize)]
struct AuthTest {
    team_id: String,
    user_id: String,
    user: Option<String>,
    team: Option<String>,
}

#[derive(Deserialize)]
struct Connection {
    url: String,
}

/// A Socket Mode message.
#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "envelope_id")]
    id: Option<String>,
    payload: Option<EventPayload>,
}

#[derive(Deserialize)]
struct EventPayload {
    team_id: String,
    event: Event,
}

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    channel_type: Option<String>,
    channel: Option<String>,
    user: Option<String>,
    #[serde(default)]
    text: String,
    bot_id: Option<String>,
    subtype: Option<String>,
}

pub(super) async fn verify(api: &Api, credentials: &Credentials) -> Result<BotInfo, String> {
    if !credentials.token.starts_with("xoxb-") {
        return Err(
            "The bot token starts with xoxb- (OAuth & Permissions in the app's settings).".into(),
        );
    }
    let Some(app_token) = credentials
        .app_token
        .as_deref()
        .filter(|token| token.starts_with("xapp-"))
    else {
        return Err(
            "Slack also needs an app-level token, starting with xapp-, with the connections:write \
             scope (Basic Information → App-Level Tokens)."
                .into(),
        );
    };
    let me: AuthTest = call(api, &credentials.token, "auth.test").await?;
    // Checks the app-level token and that Socket Mode is on.
    let _: Connection = call(api, app_token, "apps.connections.open").await?;
    let name = me.user.as_deref().unwrap_or(&me.user_id);
    Ok(BotInfo {
        name: me.team.as_deref().map_or_else(
            || format!("@{name}"),
            |workspace| format!("@{name} in {workspace}"),
        ),
        id: format!("{}:{}", me.team_id, me.user_id),
        url: None,
    })
}

pub(super) async fn listen(
    api: &Api,
    credentials: &Credentials,
    sink: &Sink,
) -> Result<(), String> {
    let app_token = credentials
        .app_token
        .as_deref()
        .ok_or("The app-level token is missing.")?;
    let connection: Connection = call(api, app_token, "apps.connections.open").await?;
    let (mut socket, _) = tokio_tungstenite::connect_async(connection.url)
        .await
        .map_err(|error| format!("could not connect to Slack: {error}"))?;
    while let Some(frame) = socket.next().await {
        let text = match frame {
            Ok(Message::Text(text)) => text,
            Ok(Message::Close(_)) => return Ok(()),
            Ok(_) => continue,
            Err(error) => return Err(format!("the Slack connection failed: {error}")),
        };
        let Ok(envelope) = serde_json::from_str::<Envelope>(&text) else {
            continue;
        };
        match envelope.kind.as_str() {
            "hello" => sink.connected(),
            // Slack rotates connections every few hours and warns first.
            "disconnect" => return Ok(()),
            _ => {}
        }
        // Every envelope is acknowledged, or Slack sends it again.
        if let Some(id) = &envelope.id {
            socket
                .send(Message::text(json!({"envelope_id": id}).to_string()))
                .await
                .map_err(|error| format!("the Slack connection failed: {error}"))?;
        }
        if envelope.kind == "events_api"
            && let Some(message) = envelope.payload.and_then(inbound)
        {
            sink.message(message);
        }
    }
    Ok(())
}

pub(super) async fn send(api: &Api, token: &str, chat: &str, text: &str) -> Result<(), String> {
    let body = json!({"channel": chat, "text": escape(text)});
    let _: Value = post(api, token, "chat.postMessage", &body).await?;
    Ok(())
}

/// A direct message from a person.
fn inbound(payload: EventPayload) -> Option<Inbound> {
    let event = payload.event;
    if event.kind != "message"
        || event.channel_type.as_deref() != Some("im")
        || event.bot_id.is_some()
        || event.subtype.is_some()
    {
        return None;
    }
    let user = event.user?;
    Some(Inbound {
        external_id: format!("{}:{user}", payload.team_id),
        display_name: user,
        chat: event.channel?,
        text: unescape(&event.text),
    })
}

/// Slack escapes these three in message text.
fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

async fn call<T: serde::de::DeserializeOwned>(
    api: &Api,
    token: &str,
    method: &str,
) -> Result<T, String> {
    post(api, token, method, &json!({})).await
}

async fn post<T: serde::de::DeserializeOwned>(
    api: &Api,
    token: &str,
    method: &str,
    body: &Value,
) -> Result<T, String> {
    let response = api
        .http
        .post(format!("{}/{method}", api.urls.slack_api_url))
        .bearer_auth(token)
        .json(body)
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(describe)?;
    let status = response.status();
    let answer: Answer = response.json().await.map_err(describe)?;
    if answer.ok {
        return serde_json::from_value(answer.fields)
            .map_err(|error| format!("Slack answered in an unexpected way: {error}"));
    }
    Err(match answer.error.as_deref() {
        Some("invalid_auth" | "not_authed" | "account_inactive" | "token_revoked") => {
            "Slack rejected the token.".to_owned()
        }
        Some("missing_scope") => format!(
            "The Slack app is missing a scope: {}.",
            answer.needed.as_deref().unwrap_or("see the docs")
        ),
        Some(error) => format!("Slack: {error}"),
        None => format!("Slack answered {status}."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(change: impl FnOnce(&mut Value)) -> EventPayload {
        let mut value = json!({"team_id": "T1", "event": {
            "type": "message", "channel_type": "im", "user": "U1", "channel": "D1", "text": "a &lt;b&gt; &amp; c",
        }});
        change(&mut value);
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn reads_direct_messages_only() {
        let read = inbound(payload(|_| {})).unwrap();
        assert_eq!(
            (
                read.external_id.as_str(),
                read.chat.as_str(),
                read.text.as_str()
            ),
            ("T1:U1", "D1", "a <b> & c")
        );
        for (key, value) in [
            ("channel_type", "channel"),
            ("bot_id", "B1"),
            ("subtype", "message_changed"),
        ] {
            let other = payload(|value_| value_["event"][key] = json!(value));
            assert!(inbound(other).is_none(), "{key}");
        }
    }

    #[test]
    fn escapes_what_it_sends() {
        assert_eq!(escape("a <b> & c"), "a &lt;b&gt; &amp; c");
    }
}
