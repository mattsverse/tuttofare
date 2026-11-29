//! Stand-ins for the chat platforms agents' bots use: the Telegram Bot API (long polling), the
//! Discord HTTP API and Gateway, and the Slack Web API and Socket Mode. Tests push what a person
//! sends with [`FakeChat::telegram`], [`FakeChat::discord`] and [`FakeChat::slack`], and read what
//! the bots answered with [`FakeChat::wait_sent`].

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast};

pub(crate) const TELEGRAM_TOKEN: &str = "123:good";
pub(crate) const DISCORD_TOKEN: &str = "discord-good";
pub(crate) const SLACK_BOT_TOKEN: &str = "xoxb-good";
pub(crate) const SLACK_APP_TOKEN: &str = "xapp-good";

/// A message a bot sent: platform, chat and text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sent {
    pub platform: &'static str,
    pub chat: String,
    pub text: String,
}

#[derive(Clone)]
pub(crate) struct FakeChat {
    pub url: String,
    updates: Arc<Mutex<VecDeque<Value>>>,
    update_arrived: Arc<Notify>,
    next_update: Arc<Mutex<i64>>,
    discord: broadcast::Sender<Value>,
    slack: broadcast::Sender<Value>,
    sent: Arc<Mutex<Vec<Sent>>>,
    /// Envelope ids Slack got acknowledgements for.
    pub slack_acks: Arc<Mutex<Vec<String>>>,
}

impl FakeChat {
    pub(crate) async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let chat = Self {
            url: format!("http://{addr}"),
            updates: Arc::default(),
            update_arrived: Arc::default(),
            next_update: Arc::default(),
            discord: broadcast::channel(16).0,
            slack: broadcast::channel(16).0,
            sent: Arc::default(),
            slack_acks: Arc::default(),
        };
        let app = Router::new()
            .route("/telegram/{bot}/{method}", post(telegram))
            .route("/discord/users/@me", get(discord_me))
            .route("/discord/gateway/bot", get(discord_gateway))
            .route("/discord/channels/{id}/messages", post(discord_send))
            .route("/discord-ws/", any(discord_ws))
            .route("/slack/{method}", post(slack))
            .route("/slack-ws", any(slack_ws))
            .with_state(chat.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        chat
    }

    pub(crate) fn telegram_url(&self) -> String {
        format!("{}/telegram", self.url)
    }

    pub(crate) fn discord_url(&self) -> String {
        format!("{}/discord", self.url)
    }

    pub(crate) fn slack_url(&self) -> String {
        format!("{}/slack", self.url)
    }

    /// A person (`from`) sends the Telegram bot `text` in their private chat.
    pub(crate) fn telegram(&self, from: i64, text: &str) {
        self.telegram_batch(from, &[text]);
    }

    /// A person (`from`) sends the Telegram bot several messages, which arrive in one poll.
    pub(crate) fn telegram_batch(&self, from: i64, texts: &[&str]) {
        let mut updates = self.updates.lock().unwrap();
        for text in texts {
            Self::push_update(&mut updates, &self.next_update, from, text);
        }
        drop(updates);
        self.update_arrived.notify_waiters();
    }

    fn push_update(updates: &mut VecDeque<Value>, next: &Mutex<i64>, from: i64, text: &str) {
        let id = {
            let mut next = next.lock().unwrap();
            *next += 1;
            *next
        };
        updates.push_back(json!({
            "update_id": id,
            "message": {
                "chat": {"id": from, "type": "private"},
                "from": {"id": from, "is_bot": false, "first_name": "Ann", "username": "ann"},
                "text": text,
            },
        }));
    }

    /// A person (`from`) sends the Discord bot a direct message in channel `dm-<from>`.
    pub(crate) fn discord(&self, from: &str, text: &str) {
        self.discord
            .send(json!({"op": 0, "s": 2, "t": "MESSAGE_CREATE", "d": {
                "channel_id": format!("dm-{from}"),
                "content": text,
                "author": {"id": from, "username": "ann"},
            }}))
            .unwrap();
    }

    /// A person (`from`, in workspace T1) sends the Slack app a direct message in `D-<from>`.
    pub(crate) fn slack(&self, from: &str, text: &str) {
        self.slack
            .send(json!({
                "type": "events_api",
                "envelope_id": format!("env-{from}-{}", text.len()),
                "payload": {"team_id": "T1", "event": {
                    "type": "message", "channel_type": "im", "user": from,
                    "channel": format!("D-{from}"), "text": text,
                }},
            }))
            .unwrap();
    }

    pub(crate) fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }

    /// Waits for a message on `chat` that contains `needle`.
    pub(crate) async fn wait_sent(&self, chat: &str, needle: &str) -> Sent {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(sent) = self
                .sent()
                .into_iter()
                .find(|sent| sent.chat == chat && sent.text.contains(needle))
            {
                return sent;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no {needle:?} on {chat}; sent {:?}",
                self.sent()
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn record(&self, platform: &'static str, chat: &str, text: &str) {
        self.sent.lock().unwrap().push(Sent {
            platform,
            chat: chat.to_owned(),
            text: text.to_owned(),
        });
    }
}

// --- Telegram -------------------------------------------------------------------------------------

async fn telegram(
    State(chat): State<FakeChat>,
    Path((bot, method)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    if bot != format!("bot{TELEGRAM_TOKEN}") {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error_code": 401, "description": "Unauthorized"})),
        )
            .into_response();
    }
    let result = match method.as_str() {
        "getMe" => json!({"id": 123, "is_bot": true, "username": "scout_bot"}),
        "deleteWebhook" => json!(true),
        "getUpdates" => {
            let offset = body["offset"].as_i64().unwrap_or(0);
            let arrived = chat.update_arrived.notified();
            let ready = |chat: &FakeChat| {
                let mut updates = chat.updates.lock().unwrap();
                updates.retain(|update| update["update_id"].as_i64().unwrap() >= offset);
                updates.iter().cloned().collect::<Vec<_>>()
            };
            let mut found = ready(&chat);
            if found.is_empty() {
                // A short long poll, so tests stay quick.
                if tokio::time::timeout(Duration::from_millis(300), arrived)
                    .await
                    .is_err()
                {
                    return Json(json!({"ok": true, "result": []})).into_response();
                }
                found = ready(&chat);
            }
            json!(found)
        }
        "sendMessage" => {
            chat.record(
                "telegram",
                &body["chat_id"]
                    .as_str()
                    .map_or_else(|| body["chat_id"].to_string(), str::to_owned),
                body["text"].as_str().unwrap(),
            );
            json!({"message_id": 1})
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    Json(json!({"ok": true, "result": result})).into_response()
}

// --- Discord --------------------------------------------------------------------------------------

fn discord_authorized(headers: &HeaderMap) -> bool {
    headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        == Some(&format!("Bot {DISCORD_TOKEN}"))
}

async fn discord_me(headers: HeaderMap) -> Response {
    if !discord_authorized(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"message": "401: Unauthorized"})),
        )
            .into_response();
    }
    Json(json!({"id": "555", "username": "scout", "bot": true})).into_response()
}

async fn discord_gateway(State(chat): State<FakeChat>, headers: HeaderMap) -> Response {
    if !discord_authorized(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let url = chat.url.replacen("http://", "ws://", 1);
    Json(json!({"url": format!("{url}/discord-ws")})).into_response()
}

async fn discord_send(
    State(chat): State<FakeChat>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if !discord_authorized(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    chat.record("discord", &id, body["content"].as_str().unwrap());
    Json(json!({"id": "m1"})).into_response()
}

async fn discord_ws(State(chat): State<FakeChat>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| discord_session(chat, socket))
}

async fn discord_session(chat: FakeChat, mut socket: WebSocket) {
    let mut events = chat.discord.subscribe();
    let hello = json!({"op": 10, "d": {"heartbeat_interval": 45_000}});
    if socket.send(Message::text(hello.to_string())).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            frame = socket.recv() => {
                let Some(Ok(Message::Text(text))) = frame else { return };
                let payload: Value = serde_json::from_str(&text).unwrap();
                if payload["op"] == 2 {
                    assert_eq!(payload["d"]["token"], DISCORD_TOKEN);
                    let ready = json!({"op": 0, "s": 1, "t": "READY", "d": {}});
                    if socket.send(Message::text(ready.to_string())).await.is_err() {
                        return;
                    }
                }
            }
            event = events.recv() => {
                let Ok(event) = event else { return };
                if socket.send(Message::text(event.to_string())).await.is_err() {
                    return;
                }
            }
        }
    }
}

// --- Slack ----------------------------------------------------------------------------------------

async fn slack(
    State(chat): State<FakeChat>,
    Path(method): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    let token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default()
        .to_owned();
    let expected = if method == "apps.connections.open" {
        SLACK_APP_TOKEN
    } else {
        SLACK_BOT_TOKEN
    };
    if token != expected {
        return Json(json!({"ok": false, "error": "invalid_auth"}));
    }
    Json(match method.as_str() {
        "auth.test" => {
            json!({"ok": true, "team_id": "T1", "team": "Acme", "user_id": "UBOT", "user": "scout"})
        }
        "apps.connections.open" => {
            let url = chat.url.replacen("http://", "ws://", 1);
            json!({"ok": true, "url": format!("{url}/slack-ws")})
        }
        "chat.postMessage" => {
            chat.record(
                "slack",
                body["channel"].as_str().unwrap(),
                body["text"].as_str().unwrap(),
            );
            json!({"ok": true, "ts": "1.0"})
        }
        _ => json!({"ok": false, "error": "unknown_method"}),
    })
}

async fn slack_ws(State(chat): State<FakeChat>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| slack_session(chat, socket))
}

async fn slack_session(chat: FakeChat, mut socket: WebSocket) {
    let mut events = chat.slack.subscribe();
    let hello = json!({"type": "hello", "num_connections": 1});
    if socket.send(Message::text(hello.to_string())).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            frame = socket.recv() => {
                let Some(Ok(Message::Text(text))) = frame else { return };
                let ack: Value = serde_json::from_str(&text).unwrap();
                if let Some(id) = ack["envelope_id"].as_str() {
                    chat.slack_acks.lock().unwrap().push(id.to_owned());
                }
            }
            event = events.recv() => {
                let Ok(event) = event else { return };
                if socket.send(Message::text(event.to_string())).await.is_err() {
                    return;
                }
            }
        }
    }
}
