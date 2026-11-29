//! Telegram bots over the Bot API, with long polling (`getUpdates`), so the server needs no public
//! URL. Only private chats are read.

use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{Api, BotInfo, Inbound, Sink, describe};

/// How long Telegram holds a `getUpdates` open when nothing arrives.
const POLL_SECONDS: u64 = 50;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Deserialize)]
struct Answer<T> {
    ok: bool,
    result: Option<T>,
    description: Option<String>,
}

#[derive(Deserialize)]
struct Me {
    id: i64,
    #[serde(default)]
    username: String,
}

#[derive(Deserialize)]
struct Update {
    update_id: i64,
    message: Option<Message>,
}

#[derive(Deserialize)]
struct Message {
    chat: Chat,
    from: Option<From>,
    text: Option<String>,
}

#[derive(Deserialize)]
struct Chat {
    id: i64,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct From {
    id: i64,
    #[serde(default)]
    is_bot: bool,
    username: Option<String>,
    #[serde(default)]
    first_name: String,
}

pub(super) async fn verify(api: &Api, token: &str) -> Result<BotInfo, String> {
    let me: Me = call(api, token, "getMe", &json!({}), REQUEST_TIMEOUT).await?;
    Ok(BotInfo {
        id: me.id.to_string(),
        name: format!("@{}", me.username),
        url: Some(format!("https://t.me/{}", me.username)),
    })
}

/// Polls for updates from `offset`, which it moves past each update it hands on.
pub(super) async fn listen(
    api: &Api,
    token: &str,
    sink: &Sink,
    offset: &mut i64,
) -> Result<(), String> {
    // getUpdates refuses to run while a webhook is set.
    let _: Value = call(api, token, "deleteWebhook", &json!({}), REQUEST_TIMEOUT).await?;
    loop {
        let body = json!({
            "offset": *offset,
            "timeout": POLL_SECONDS,
            "allowed_updates": ["message"],
        });
        let wait = Duration::from_secs(POLL_SECONDS) + REQUEST_TIMEOUT;
        let updates: Vec<Update> = call(api, token, "getUpdates", &body, wait).await?;
        sink.connected();
        for update in updates {
            *offset = (*offset).max(update.update_id + 1);
            if let Some(message) = update.message.and_then(inbound) {
                sink.message(message);
            }
        }
    }
}

pub(super) async fn send(api: &Api, token: &str, chat: &str, text: &str) -> Result<(), String> {
    let _: Value = call(
        api,
        token,
        "sendMessage",
        &json!({"chat_id": chat, "text": text}),
        REQUEST_TIMEOUT,
    )
    .await?;
    Ok(())
}

/// A text a person sent the bot in a private chat.
fn inbound(message: Message) -> Option<Inbound> {
    let from = message.from.filter(|from| !from.is_bot)?;
    if message.chat.kind != "private" {
        return None;
    }
    Some(Inbound {
        external_id: from.id.to_string(),
        display_name: from
            .username
            .map_or(from.first_name, |username| format!("@{username}")),
        chat: message.chat.id.to_string(),
        text: message.text.unwrap_or_default(),
    })
}

async fn call<T: DeserializeOwned>(
    api: &Api,
    token: &str,
    method: &str,
    body: &Value,
    timeout: Duration,
) -> Result<T, String> {
    let url = format!("{}/bot{token}/{method}", api.urls.telegram_api_url);
    let response = api
        .http
        .post(url)
        .json(body)
        .timeout(timeout)
        .send()
        .await
        .map_err(describe)?;
    let status = response.status();
    let answer: Answer<T> = response.json().await.map_err(describe)?;
    if answer.ok
        && let Some(result) = answer.result
    {
        return Ok(result);
    }
    Err(match (status.as_u16(), answer.description) {
        (401 | 404, _) => "Telegram rejected the token.".to_owned(),
        (409, _) => "Another program is reading this bot's messages. Stop it, or make a new bot \
                     for this agent."
            .to_owned(),
        (_, Some(description)) => format!("Telegram: {description}"),
        (_, None) => format!("Telegram answered {status}."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(chat_type: &str, is_bot: bool) -> Message {
        serde_json::from_value(json!({
            "chat": {"id": 42, "type": chat_type},
            "from": {"id": 7, "is_bot": is_bot, "first_name": "Ann"},
            "text": "hello",
        }))
        .unwrap()
    }

    #[test]
    fn reads_private_texts_only() {
        let read = inbound(message("private", false)).unwrap();
        assert_eq!((read.external_id.as_str(), read.chat.as_str()), ("7", "42"));
        assert_eq!(read.display_name, "Ann");
        assert!(inbound(message("group", false)).is_none());
        assert!(inbound(message("private", true)).is_none());
    }
}
