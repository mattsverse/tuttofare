//! Discord bots over the Gateway (a WebSocket the server opens), answered with the HTTP API. Only
//! direct messages are read: the `DIRECT_MESSAGES` intent, which needs no privileged intent since
//! Discord sends message content in DMs to the bot.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use super::{Api, BotInfo, Inbound, Sink, describe};

/// `DIRECT_MESSAGES`.
const INTENTS: u64 = 1 << 12;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Discord's usual heartbeat, should Hello leave it out.
const DEFAULT_HEARTBEAT_MS: u64 = 41_250;

#[derive(Deserialize)]
struct Me {
    id: String,
    username: Option<String>,
}

#[derive(Deserialize)]
struct Gateway {
    url: String,
}

/// A Gateway payload.
#[derive(Deserialize)]
struct Event {
    op: u64,
    #[serde(default)]
    d: Value,
    s: Option<u64>,
    t: Option<String>,
}

#[derive(Deserialize)]
struct Hello {
    heartbeat_interval: Option<u64>,
}

#[derive(Deserialize)]
struct MessageCreate {
    channel_id: String,
    guild_id: Option<String>,
    #[serde(default)]
    content: String,
    author: Author,
}

#[derive(Deserialize)]
struct Author {
    id: String,
    username: Option<String>,
    global_name: Option<String>,
    #[serde(default)]
    bot: bool,
}

#[derive(Deserialize)]
struct Failure {
    message: Option<String>,
}

pub(super) async fn verify(api: &Api, token: &str) -> Result<BotInfo, String> {
    let me: Me = get(api, token, "/users/@me").await?;
    Ok(BotInfo {
        name: me.username.unwrap_or_else(|| me.id.clone()),
        // A bot's user id is its application id: this adds it to a server, so people who share
        // one with it can message it.
        url: Some(format!(
            "https://discord.com/oauth2/authorize?client_id={}&scope=bot",
            me.id
        )),
        id: me.id,
    })
}

pub(super) async fn listen(api: &Api, token: &str, sink: &Sink) -> Result<(), String> {
    let gateway: Gateway = get(api, token, "/gateway/bot").await?;
    let (mut socket, _) =
        tokio_tungstenite::connect_async(format!("{}/?v=10&encoding=json", gateway.url))
            .await
            .map_err(|error| format!("could not connect to the Discord Gateway: {error}"))?;
    let mut sequence: Option<u64> = None;
    let mut heartbeat: Option<tokio::time::Interval> = None;
    let mut acknowledged = true;
    loop {
        let frame = tokio::select! {
            frame = socket.next() => frame,
            () = tick(heartbeat.as_mut()) => {
                if !acknowledged {
                    // A zombie connection: Discord asks clients to reconnect.
                    return Ok(());
                }
                acknowledged = false;
                send_json(&mut socket, &json!({"op": 1, "d": sequence})).await?;
                continue;
            }
        };
        let text = match frame {
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(Message::Close(close))) => return closed(close.map(|close| close.code)),
            Some(Ok(_)) => continue,
            Some(Err(error)) => return Err(format!("the Discord Gateway failed: {error}")),
            None => return Ok(()),
        };
        let Ok(event) = serde_json::from_str::<Event>(&text) else {
            continue;
        };
        match event.op {
            // Hello: start heartbeats and identify.
            10 => {
                let every = serde_json::from_value::<Hello>(event.d)
                    .ok()
                    .and_then(|hello| hello.heartbeat_interval)
                    .unwrap_or(DEFAULT_HEARTBEAT_MS);
                let every = Duration::from_millis(every.max(1000));
                let mut interval =
                    tokio::time::interval_at(tokio::time::Instant::now() + every, every);
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                heartbeat = Some(interval);
                let identify = json!({"op": 2, "d": {
                    "token": token,
                    "intents": INTENTS,
                    "properties": {"os": std::env::consts::OS, "browser": "tuttofare", "device": "tuttofare"},
                }});
                send_json(&mut socket, &identify).await?;
            }
            0 => {
                sequence = event.s.or(sequence);
                match event.t.as_deref() {
                    Some("READY") => sink.connected(),
                    Some("MESSAGE_CREATE") => {
                        if let Some(message) =
                            serde_json::from_value(event.d).ok().and_then(inbound)
                        {
                            sink.message(message);
                        }
                    }
                    _ => {}
                }
            }
            1 => send_json(&mut socket, &json!({"op": 1, "d": sequence})).await?,
            11 => acknowledged = true,
            // Reconnect.
            7 => return Ok(()),
            9 => return Err("Discord ended the session.".into()),
            _ => {}
        }
    }
}

pub(super) async fn send(api: &Api, token: &str, chat: &str, text: &str) -> Result<(), String> {
    let response = api
        .http
        .post(format!(
            "{}/channels/{chat}/messages",
            api.urls.discord_api_url
        ))
        .header("Authorization", format!("Bot {token}"))
        .json(&json!({"content": text, "allowed_mentions": {"parse": []}}))
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(describe)?;
    let _: Value = check(response).await?;
    Ok(())
}

/// A direct message from a person.
fn inbound(message: MessageCreate) -> Option<Inbound> {
    if message.guild_id.is_some() || message.author.bot {
        return None;
    }
    let author = message.author;
    let display_name = author
        .global_name
        .or(author.username)
        .unwrap_or_else(|| author.id.clone());
    Some(Inbound {
        external_id: author.id,
        display_name,
        chat: message.channel_id,
        text: message.content,
    })
}

fn closed(code: Option<CloseCode>) -> Result<(), String> {
    match code.map(u16::from) {
        Some(4004) => Err("Discord rejected the token.".into()),
        Some(4013 | 4014) => Err("Discord refused the bot's intents.".into()),
        _ => Ok(()),
    }
}

async fn tick(interval: Option<&mut tokio::time::Interval>) {
    match interval {
        Some(interval) => {
            interval.tick().await;
        }
        None => std::future::pending().await,
    }
}

async fn send_json<S>(socket: &mut S, value: &Value) -> Result<(), String>
where
    S: SinkExt<Message> + Unpin,
    S::Error: std::fmt::Display,
{
    socket
        .send(Message::text(value.to_string()))
        .await
        .map_err(|error| format!("the Discord Gateway failed: {error}"))
}

async fn get<T: DeserializeOwned>(api: &Api, token: &str, path: &str) -> Result<T, String> {
    let response = api
        .http
        .get(format!("{}{path}", api.urls.discord_api_url))
        .header("Authorization", format!("Bot {token}"))
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(describe)?;
    check(response).await
}

async fn check<T: DeserializeOwned>(response: reqwest::Response) -> Result<T, String> {
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err("Discord rejected the token.".into());
    }
    if status.is_success() {
        return response.json().await.map_err(describe);
    }
    let failure: Option<Failure> = response.json().await.ok();
    Err(failure.and_then(|failure| failure.message).map_or_else(
        || format!("Discord answered {status}."),
        |message| format!("Discord: {message}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(guild: Option<&str>, bot: bool) -> MessageCreate {
        serde_json::from_value(json!({
            "channel_id": "c1", "guild_id": guild, "content": "hi",
            "author": {"id": "u1", "username": "ann", "global_name": "Ann", "bot": bot},
        }))
        .unwrap()
    }

    #[test]
    fn reads_direct_messages_only() {
        let read = inbound(message(None, false)).unwrap();
        assert_eq!(
            (
                read.external_id.as_str(),
                read.chat.as_str(),
                read.display_name.as_str()
            ),
            ("u1", "c1", "Ann")
        );
        assert!(inbound(message(Some("g1"), false)).is_none());
        assert!(inbound(message(None, true)).is_none());
    }
}
