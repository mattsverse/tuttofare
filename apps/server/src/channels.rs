//! Chat channels: people talk to agents from Telegram, Discord and Slack.
//!
//! Each agent may have its own bot on each platform ([`ChannelKind`]). Its tokens are stored
//! encrypted with the agent's space, and the server keeps one outbound connection per bot (Telegram
//! long polling, the Discord Gateway, Slack Socket Mode), so no public URL is needed.
//!
//! Bots answer only people who linked their account on that platform to Tuttofare: a person makes
//! a one-time code in the web app and sends it to any agent's bot. Each person then picks the
//! agents they want to talk to ([`set_pick`]); a bot whose agent they did not pick, or whose space
//! they are not in, says so and passes nothing on.
//!
//! A message reaches the agent like a trigger's ([`triggers::deliver`]), headed
//! `[telegram message from <name> <email>, ref <id>]`. When the agent settles, the last assistant
//! message after that user message in pi's history goes back to the chat it came from. Questions
//! the agent asks a person meanwhile are pointed out in the chat, since they are answered in the
//! web app.

mod discord;
mod routes;
mod slack;
mod telegram;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use utoipa::ToSchema;

pub use routes::router;

use crate::agents::{self, Settled, StatusChange, Supervisor};
use crate::auth::User;
use crate::config::ChannelArgs;
use crate::db::Db;
use crate::error::{ApiError, ApiResult};
use crate::secrets::Cipher;
use crate::time::now_millis;
use crate::triggers::{self, Delivery};

/// How long a message waits for its agent to be ready.
const START_WAIT: Duration = Duration::from_secs(30);
/// The pause between the parts of a long message.
const SEND_GAP: Duration = Duration::from_millis(1100);
/// How long link codes last.
const CODE_TTL: Duration = Duration::from_mins(10);
/// Replies still unmatched after this long are given up.
const PENDING_TTL: Duration = Duration::from_hours(1);
/// Reconnect delays: from the first, doubling up to the last.
const BACKOFF: (Duration, Duration) = (Duration::from_secs(1), Duration::from_mins(1));
/// A connection that lasted this long resets the backoff.
const HEALTHY: Duration = Duration::from_mins(1);
/// Link code characters: no 0/O or 1/I. 32 of them, so a random byte maps without bias.
const CODE_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const CODE_LEN: usize = 8;

/// A chat platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    Telegram,
    Discord,
    Slack,
}

impl ChannelKind {
    pub const ALL: [Self; 3] = [Self::Telegram, Self::Discord, Self::Slack];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Telegram => "telegram",
            Self::Discord => "discord",
            Self::Slack => "slack",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Telegram => "Telegram",
            Self::Discord => "Discord",
            Self::Slack => "Slack",
        }
    }

    /// The longest message the platform takes, in UTF-16 code units, with some room to spare.
    const fn max_message(self) -> usize {
        match self {
            Self::Telegram => 4000,
            Self::Discord => 1900,
            Self::Slack => 3900,
        }
    }
}

/// Whether a bot is connected to its platform right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChannelState {
    Connecting,
    Connected,
    /// The last attempt failed; `error` says why. It keeps retrying.
    Error,
}

/// An agent's bot on one platform.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Channel {
    pub kind: ChannelKind,
    /// How people find the bot, such as `@scout_bot`.
    pub bot_name: String,
    /// Opens a chat with the bot (Telegram) or adds it to a server (Discord), when there is one.
    pub bot_url: Option<String>,
    pub state: ChannelState,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A bot's tokens. Slack also needs an app-level token for Socket Mode.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Credentials {
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_token: Option<String>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Credentials([redacted])")
    }
}

/// What a platform says about a bot whose tokens work.
#[derive(Debug, Clone)]
pub(crate) struct BotInfo {
    pub id: String,
    pub name: String,
    pub url: Option<String>,
}

/// A text message someone sent a bot directly.
#[derive(Debug, Clone)]
pub(crate) struct Inbound {
    /// The sender's platform user id (for Slack `<team>:<user>`).
    pub external_id: String,
    pub display_name: String,
    /// Where to answer: a chat, DM channel or conversation id.
    pub chat: String,
    pub text: String,
}

#[derive(Debug)]
struct ChannelRecord {
    id: String,
    agent_id: String,
    kind: ChannelKind,
    credentials: Credentials,
    bot_name: String,
    bot_url: Option<String>,
    created_at: i64,
    updated_at: i64,
}

#[derive(sqlx::FromRow)]
struct ChannelRow {
    id: String,
    agent_id: String,
    space_id: String,
    kind: String,
    credentials: String,
    bot_name: String,
    bot_url: Option<String>,
    created_at: i64,
    updated_at: i64,
}

/// A person's linked account on a chat platform.
#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct ChatAccount {
    #[schema(value_type = ChannelKind)]
    pub kind: String,
    /// Their name on the platform when they linked.
    pub display_name: String,
    pub created_at: i64,
}

/// A message waiting for the agent's answer.
#[derive(Debug, Clone)]
struct Pending {
    reference: String,
    channel_id: String,
    chat: String,
    /// Who sent it, checked again before anything goes back.
    user_id: String,
    external_id: String,
    at: Instant,
}

/// The platform APIs, with one HTTP client.
#[derive(Debug, Clone)]
pub(crate) struct Api {
    pub http: reqwest::Client,
    pub urls: ChannelArgs,
}

/// What a bot's connection reports back while it listens.
pub(crate) struct Sink {
    channels: Channels,
    channel: Arc<ChannelRecord>,
    messages: mpsc::UnboundedSender<Inbound>,
}

impl Sink {
    /// The platform accepted the connection.
    pub(crate) fn connected(&self) {
        self.channels
            .set_status(&self.channel.id, ChannelState::Connected, None);
    }

    /// Someone sent the bot a message. It is handled in the background, after the bot's earlier
    /// messages, so a chat's messages reach the agent in order.
    pub(crate) fn message(&self, message: Inbound) {
        if self.messages.send(message).is_err() {
            tracing::warn!(channel = %self.channel.id, "a chat message arrived after its bot stopped");
        }
    }
}

/// Runs every agent's bots and routes their messages. Cheap to clone.
#[derive(Clone)]
pub struct Channels {
    inner: Arc<Inner>,
}

struct Inner {
    db: Db,
    cipher: Cipher,
    agents: Supervisor,
    api: Api,
    origin: String,
    /// The listening task of each channel, by channel id.
    tasks: Mutex<HashMap<String, JoinHandle<()>>>,
    status: Mutex<HashMap<String, (ChannelState, Option<String>)>>,
    /// Messages waiting for an answer, by agent id.
    pending: Mutex<HashMap<String, Vec<Pending>>>,
    /// Questions already pointed out in chats, by agent id.
    asked: Mutex<HashMap<String, HashSet<String>>>,
}

impl std::fmt::Debug for Channels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Channels").finish_non_exhaustive()
    }
}

impl Channels {
    /// # Errors
    ///
    /// When the HTTP client cannot be built.
    pub fn new(
        db: Db,
        cipher: Cipher,
        agents: Supervisor,
        origin: &str,
        urls: ChannelArgs,
    ) -> reqwest::Result<Self> {
        let http = crate::runtime::http_client(None)?;
        Ok(Self {
            inner: Arc::new(Inner {
                db,
                cipher,
                agents,
                api: Api { http, urls },
                origin: origin.trim_end_matches('/').to_owned(),
                tasks: Mutex::default(),
                status: Mutex::default(),
                pending: Mutex::default(),
                asked: Mutex::default(),
            }),
        })
    }

    /// Connects every bot and starts sending answers back.
    ///
    /// # Errors
    ///
    /// When the database fails.
    pub async fn spawn(&self) -> ApiResult<usize> {
        let this = self.clone();
        let mut settled = self.inner.agents.watch_settled();
        tokio::spawn(async move {
            loop {
                match settled.recv().await {
                    Ok(settled) => this.answer(&settled).await,
                    Err(broadcast::error::RecvError::Lagged(missed)) => {
                        tracing::warn!(missed, "chat channels missed settles");
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        let this = self.clone();
        let mut changes = self.inner.agents.watch_all();
        tokio::spawn(async move {
            loop {
                match changes.recv().await {
                    Ok(change) => this.point_out_questions(&change).await,
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        let channels = self.load("").await?;
        let count = channels.len();
        for channel in channels {
            self.start(channel);
        }
        Ok(count)
    }

    /// Drops what waits on an agent that is going away.
    fn forget_agent(&self, agent_id: &str) {
        lock(&self.inner.pending).remove(agent_id);
        lock(&self.inner.asked).remove(agent_id);
    }

    fn start(&self, channel: ChannelRecord) {
        let id = channel.id.clone();
        self.stop(&id);
        self.set_status(&id, ChannelState::Connecting, None);
        let this = self.clone();
        let task = tokio::spawn(async move { this.run(Arc::new(channel)).await });
        lock(&self.inner.tasks).insert(id, task);
    }

    fn stop(&self, channel_id: &str) {
        let task = lock(&self.inner.tasks).remove(channel_id);
        if let Some(task) = task {
            task.abort();
        }
        lock(&self.inner.status).remove(channel_id);
    }

    /// Runs the bot until stopped: its connection, and its messages one at a time.
    async fn run(self, channel: Arc<ChannelRecord>) {
        let (messages, mut inbox) = mpsc::unbounded_channel();
        // One message at a time, in the order they arrived; it stops with the bot.
        let handler = async {
            while let Some(message) = inbox.recv().await {
                self.handle(&channel, message).await;
            }
        };
        tokio::join!(self.listen_loop(&channel, &messages), handler);
    }

    /// Listens until stopped, reconnecting with backoff.
    async fn listen_loop(
        &self,
        channel: &Arc<ChannelRecord>,
        messages: &mpsc::UnboundedSender<Inbound>,
    ) {
        let mut backoff = BACKOFF.0;
        // Telegram's update offset outlives reconnects, so a batch is never handled twice.
        let mut offset: i64 = 0;
        loop {
            let sink = Sink {
                channels: self.clone(),
                channel: Arc::clone(channel),
                messages: messages.clone(),
            };
            let started = Instant::now();
            let result = listen(
                &self.inner.api,
                channel.kind,
                &channel.credentials,
                &sink,
                &mut offset,
            )
            .await;
            if started.elapsed() >= HEALTHY {
                backoff = BACKOFF.0;
            }
            match result {
                // The platform asked for a reconnect.
                Ok(()) => self.set_status(&channel.id, ChannelState::Connecting, None),
                Err(error) => {
                    tracing::info!(channel = %channel.id, kind = channel.kind.as_str(), %error, "chat channel disconnected");
                    self.set_status(&channel.id, ChannelState::Error, Some(error));
                }
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(BACKOFF.1);
        }
    }

    fn set_status(&self, channel_id: &str, state: ChannelState, error: Option<String>) {
        lock(&self.inner.status).insert(channel_id.to_owned(), (state, error));
    }

    fn status(&self, channel_id: &str) -> (ChannelState, Option<String>) {
        lock(&self.inner.status)
            .get(channel_id)
            .cloned()
            .unwrap_or((ChannelState::Connecting, None))
    }

    fn view(&self, channel: &ChannelRecord) -> Channel {
        let (state, error) = self.status(&channel.id);
        Channel {
            kind: channel.kind,
            bot_name: channel.bot_name.clone(),
            bot_url: channel.bot_url.clone(),
            state,
            error,
            created_at: channel.created_at,
            updated_at: channel.updated_at,
        }
    }

    // --- Storage ------------------------------------------------------------------------------

    /// Channels of one agent, or of every agent when `agent_id` is empty.
    async fn load(&self, agent_id: &str) -> ApiResult<Vec<ChannelRecord>> {
        let rows: Vec<ChannelRow> = sqlx::query_as(
            "SELECT c.id, c.agent_id, a.space_id, c.kind, c.credentials, c.bot_name, c.bot_url, \
             c.created_at, c.updated_at FROM agent_channels c JOIN agents a ON a.id = c.agent_id \
             WHERE $1 = '' OR c.agent_id = $1 ORDER BY c.created_at",
        )
        .bind(agent_id)
        .fetch_all(self.inner.db.pool())
        .await?;
        let mut channels = Vec::new();
        for row in rows {
            let Some(kind) = ChannelKind::parse(&row.kind) else {
                continue;
            };
            let aad = associated_data(&row.space_id, &row.agent_id, kind);
            let credentials = self
                .inner
                .cipher
                .decrypt(&aad, &row.credentials)
                .and_then(|json| serde_json::from_str(&json).ok());
            let Some(credentials) = credentials else {
                tracing::warn!(channel = %row.id, "could not decrypt a chat channel's tokens");
                continue;
            };
            channels.push(ChannelRecord {
                id: row.id,
                agent_id: row.agent_id,
                kind,
                credentials,
                bot_name: row.bot_name,
                bot_url: row.bot_url,
                created_at: row.created_at,
                updated_at: row.updated_at,
            });
        }
        Ok(channels)
    }

    async fn channel(&self, channel_id: &str) -> ApiResult<Option<ChannelRecord>> {
        let agent_id: Option<String> =
            sqlx::query_scalar("SELECT agent_id FROM agent_channels WHERE id = $1")
                .bind(channel_id)
                .fetch_optional(self.inner.db.pool())
                .await?;
        let Some(agent_id) = agent_id else {
            return Ok(None);
        };
        Ok(self
            .load(&agent_id)
            .await?
            .into_iter()
            .find(|channel| channel.id == channel_id))
    }

    /// The agent's bots.
    pub(crate) async fn list(&self, agent_id: &str) -> ApiResult<Vec<Channel>> {
        Ok(self
            .load(agent_id)
            .await?
            .iter()
            .map(|channel| self.view(channel))
            .collect())
    }

    /// Checks the tokens with the platform, stores them and (re)connects the bot.
    pub(crate) async fn put(
        &self,
        agent: &agents::AgentRecord,
        kind: ChannelKind,
        credentials: Credentials,
    ) -> ApiResult<Channel> {
        let bot = verify(&self.inner.api, kind, &credentials)
            .await
            .map_err(|error| ApiError::BadRequest("channel_rejected", error))?;
        let db = &self.inner.db;
        let taken: Option<String> = sqlx::query_scalar(
            "SELECT agent_id FROM agent_channels WHERE kind = $1 AND bot_id = $2",
        )
        .bind(kind.as_str())
        .bind(&bot.id)
        .fetch_optional(db.pool())
        .await?;
        if taken.is_some_and(|id| id != agent.id) {
            return Err(ApiError::Conflict(
                "bot_in_use",
                format!("{} already answers for another agent.", bot.name),
            ));
        }
        let json = serde_json::to_string(&credentials).map_err(ApiError::internal)?;
        let sealed = self
            .inner
            .cipher
            .encrypt(&associated_data(&agent.space_id, &agent.id, kind), &json);
        let now = now_millis();
        let updated = sqlx::query(
            "UPDATE agent_channels SET credentials = $1, bot_id = $2, bot_name = $3, bot_url = $4, \
             updated_at = $5 WHERE agent_id = $6 AND kind = $7",
        )
        .bind(&sealed)
        .bind(&bot.id)
        .bind(&bot.name)
        .bind(bot.url.as_deref())
        .bind(now)
        .bind(&agent.id)
        .bind(kind.as_str())
        .execute(db.pool())
        .await?
        .rows_affected();
        if updated == 0 {
            sqlx::query(
                "INSERT INTO agent_channels (id, agent_id, kind, credentials, bot_id, bot_name, \
                 bot_url, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8)",
            )
            .bind(uuid::Uuid::now_v7().to_string())
            .bind(&agent.id)
            .bind(kind.as_str())
            .bind(&sealed)
            .bind(&bot.id)
            .bind(&bot.name)
            .bind(bot.url.as_deref())
            .bind(now)
            .execute(db.pool())
            .await?;
        }
        let channel = self
            .load(&agent.id)
            .await?
            .into_iter()
            .find(|channel| channel.kind == kind)
            .ok_or_else(|| ApiError::internal("the channel was not saved"))?;
        let view = Channel {
            state: ChannelState::Connecting,
            error: None,
            ..self.view(&channel)
        };
        self.start(channel);
        Ok(view)
    }

    /// Disconnects and forgets the agent's bot on `kind`. False when it had none.
    pub(crate) async fn delete(&self, agent_id: &str, kind: ChannelKind) -> ApiResult<bool> {
        let id: Option<String> =
            sqlx::query_scalar("SELECT id FROM agent_channels WHERE agent_id = $1 AND kind = $2")
                .bind(agent_id)
                .bind(kind.as_str())
                .fetch_optional(self.inner.db.pool())
                .await?;
        let Some(id) = id else {
            return Ok(false);
        };
        sqlx::query("DELETE FROM agent_channels WHERE id = $1")
            .bind(&id)
            .execute(self.inner.db.pool())
            .await?;
        self.stop(&id);
        Ok(true)
    }

    /// Stops every bot of the agent, before the agent is deleted.
    pub(crate) async fn stop_agent(&self, agent_id: &str) -> ApiResult<()> {
        let ids: Vec<String> =
            sqlx::query_scalar("SELECT id FROM agent_channels WHERE agent_id = $1")
                .bind(agent_id)
                .fetch_all(self.inner.db.pool())
                .await?;
        for id in ids {
            self.stop(&id);
        }
        self.forget_agent(agent_id);
        Ok(())
    }

    // --- Messages -----------------------------------------------------------------------------

    async fn handle(&self, channel: &ChannelRecord, message: Inbound) {
        let reply = match self.receive(channel, &message).await {
            Ok(reply) => reply,
            Err(error) => {
                tracing::warn!(channel = %channel.id, %error, "could not handle a chat message");
                Some("Something went wrong on Tuttofare's side. Try again later.".to_owned())
            }
        };
        if let Some(reply) = reply {
            self.send(channel, &message.chat, &reply).await;
        }
    }

    /// Passes a message to the agent, or links the sender's account. Returns what to answer at
    /// once, if anything; the agent's own answer comes when it settles.
    async fn receive(
        &self,
        channel: &ChannelRecord,
        message: &Inbound,
    ) -> ApiResult<Option<String>> {
        let db = &self.inner.db;
        let text = message.text.trim();
        if let Some(code) = link_code(text) {
            return self.link(channel, message, &code).await.map(Some);
        }
        let Some(agent) = agents::get(db, &channel.agent_id).await? else {
            return Ok(None);
        };
        let label = channel.kind.label();
        let Some(user) = account_owner(db, channel.kind, &message.external_id).await? else {
            return Ok(Some(format!(
                "Hi! I only answer people who linked their {label} account to Tuttofare. In \
                 Tuttofare, open {} → Chat apps, choose Link {label} and send me the code.",
                agent.name
            )));
        };
        if crate::spaces::role(db, &user.id, &agent.space_id)
            .await?
            .is_none()
        {
            return Ok(Some(format!(
                "{} belongs to a space you are not in.",
                agent.name
            )));
        }
        if !picked(db, &user.id, &agent.id).await? {
            return Ok(Some(format!(
                "You have not picked {} to talk to on {label}. Turn it on in Tuttofare: {} → \
                 Chat apps.",
                agent.name, agent.name
            )));
        }
        if text.is_empty() {
            return Ok(Some("I can only read text for now.".to_owned()));
        }
        if text == "/start" {
            return Ok(Some(format!(
                "Hi {}, this is {}. Send me a message.",
                user.name, agent.name
            )));
        }
        let reference = uuid::Uuid::now_v7().to_string();
        let prompt = format!(
            "{}{text}",
            header(channel.kind, &user.name, &user.email, &reference)
        );
        // Recorded first: a quick agent can settle before `deliver` returns.
        lock(&self.inner.pending)
            .entry(agent.id.clone())
            .or_default()
            .push(Pending {
                reference: reference.clone(),
                channel_id: channel.id.clone(),
                chat: message.chat.clone(),
                user_id: user.id.clone(),
                external_id: message.external_id.clone(),
                at: Instant::now(),
            });
        let delivery =
            triggers::deliver(db, &self.inner.agents, &agent.id, &prompt, START_WAIT).await;
        let reply = match delivery {
            Delivery::Delivered => return Ok(None),
            Delivery::Queued => {
                return Ok(Some(format!(
                    "{} is busy. It will read this after its current work.",
                    agent.name
                )));
            }
            Delivery::AgentStopped => {
                format!("{} is stopped. Start it in Tuttofare first.", agent.name)
            }
            Delivery::NotReady => {
                format!("{} is not ready yet. Try again in a minute.", agent.name)
            }
            Delivery::Failed(error) => {
                tracing::warn!(agent = %agent.id, %error, "could not deliver a chat message");
                format!("Could not reach {}. Try again later.", agent.name)
            }
        };
        if let Some(waiting) = lock(&self.inner.pending).get_mut(&agent.id) {
            waiting.retain(|pending| pending.reference != reference);
        }
        Ok(Some(reply))
    }

    /// Links the sender's account to the person who made `code`, and picks this bot's agent for
    /// them when they are in its space.
    async fn link(
        &self,
        channel: &ChannelRecord,
        message: &Inbound,
        code: &str,
    ) -> ApiResult<String> {
        let db = &self.inner.db;
        let hash = crate::auth::hash_token(code);
        let user_id: Option<String> = sqlx::query_scalar(
            "SELECT user_id FROM chat_link_codes WHERE code_hash = $1 AND expires_at > $2",
        )
        .bind(&hash)
        .bind(now_millis())
        .fetch_optional(db.pool())
        .await?;
        let used = sqlx::query("DELETE FROM chat_link_codes WHERE code_hash = $1")
            .bind(&hash)
            .execute(db.pool())
            .await?
            .rows_affected();
        let (Some(user_id), 1) = (user_id, used) else {
            return Ok(
                "That code is wrong or has expired. Make a new one in Tuttofare.".to_owned(),
            );
        };
        let kind = channel.kind.as_str();
        let mut tx = db.pool().begin().await?;
        // An account belongs to one person, and a person has one account per platform.
        sqlx::query(
            "DELETE FROM chat_accounts WHERE kind = $1 AND (external_id = $2 OR user_id = $3)",
        )
        .bind(kind)
        .bind(&message.external_id)
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO chat_accounts (id, user_id, kind, external_id, display_name, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(uuid::Uuid::now_v7().to_string())
        .bind(&user_id)
        .bind(kind)
        .bind(&message.external_id)
        .bind(&message.display_name)
        .bind(now_millis())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let label = channel.kind.label();
        let Some(agent) = agents::get(db, &channel.agent_id).await? else {
            return Ok(format!("Your {label} account is linked to Tuttofare."));
        };
        if crate::spaces::role(db, &user_id, &agent.space_id)
            .await?
            .is_none()
        {
            return Ok(format!(
                "Your {label} account is linked to Tuttofare. Pick the agents you want to talk \
                 to there."
            ));
        }
        set_pick(db, &user_id, &agent.id, true).await?;
        Ok(format!(
            "Your {label} account is linked to Tuttofare. Say hi to {}!",
            agent.name
        ))
    }

    /// Sends the agent's answers to the chats waiting for them.
    async fn answer(&self, settled: &Settled) {
        let history = completed(&settled.history, settled.last.as_ref());
        // Answered entries leave under one lock, so questions the next run asks meanwhile still
        // find the ones that wait.
        let mut replies = Vec::new();
        {
            let mut pending = lock(&self.inner.pending);
            let Some(waiting) = pending.get_mut(&settled.agent_id) else {
                return;
            };
            waiting.retain(|entry| match reply_for(history, &entry.reference) {
                Reply::Text(text) => {
                    replies.push((entry.clone(), text));
                    false
                }
                Reply::Silent => {
                    replies.push((entry.clone(), "(It ended without a reply.)".to_owned()));
                    false
                }
                // Still queued behind other work.
                Reply::NotYet => entry.at.elapsed() < PENDING_TTL,
            });
            if waiting.is_empty() {
                pending.remove(&settled.agent_id);
            }
        }
        if replies.is_empty() {
            return;
        }
        lock(&self.inner.asked).remove(&settled.agent_id);
        for (pending, text) in replies {
            match self.channel(&pending.channel_id).await {
                Ok(Some(channel)) if self.may_hear(&channel, &pending).await => {
                    self.send(&channel, &pending.chat, &text).await;
                }
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, "could not load a chat channel"),
            }
        }
    }

    /// Tells chats waiting on an agent that it asked a question, which people answer in the web
    /// app.
    async fn point_out_questions(&self, change: &StatusChange) {
        let mut chats: Vec<Pending> = lock(&self.inner.pending)
            .get(&change.agent_id)
            .cloned()
            .unwrap_or_default();
        if chats.is_empty() {
            return;
        }
        chats.sort_by(|a, b| (&a.channel_id, &a.chat).cmp(&(&b.channel_id, &b.chat)));
        chats.dedup_by(|a, b| a.channel_id == b.channel_id && a.chat == b.chat);
        let fresh: Vec<String> = {
            let mut asked = lock(&self.inner.asked);
            let seen = asked.entry(change.agent_id.clone()).or_default();
            let fresh = change
                .status
                .pending_input
                .iter()
                .filter(|request| seen.insert(request.id.clone()))
                .map(|request| request.title.clone())
                .collect();
            drop(asked);
            fresh
        };
        if fresh.is_empty() || chats.is_empty() {
            return;
        }
        let Ok(Some(agent)) = agents::get(&self.inner.db, &change.agent_id).await else {
            return;
        };
        let link = format!(
            "{}/s/{}/agents/{}",
            self.inner.origin, agent.space_id, agent.id
        );
        for title in fresh {
            let text = format!(
                "{} is waiting for an answer in Tuttofare: {title}\n{link}",
                agent.name
            );
            for pending in &chats {
                if let Ok(Some(channel)) = self.channel(&pending.channel_id).await
                    && self.may_hear(&channel, pending).await
                {
                    self.send(&channel, &pending.chat, &text).await;
                }
            }
        }
    }

    /// Whether the sender of `pending` may still hear from the bot's agent: the account is still
    /// theirs, and they are still in its space and still pick it.
    async fn may_hear(&self, channel: &ChannelRecord, pending: &Pending) -> bool {
        let db = &self.inner.db;
        let check = async {
            let owner = account_owner(db, channel.kind, &pending.external_id).await?;
            if owner.is_none_or(|user| user.id != pending.user_id) {
                return Ok(false);
            }
            let Some(agent) = agents::get(db, &channel.agent_id).await? else {
                return Ok(false);
            };
            let member = crate::spaces::role(db, &pending.user_id, &agent.space_id)
                .await?
                .is_some();
            Ok::<_, ApiError>(member && picked(db, &pending.user_id, &agent.id).await?)
        };
        check.await.unwrap_or_else(|error| {
            tracing::warn!(%error, "could not check who may hear an agent");
            false
        })
    }

    async fn send(&self, channel: &ChannelRecord, chat: &str, text: &str) {
        for (n, part) in split(text, channel.kind.max_message())
            .into_iter()
            .enumerate()
        {
            if n > 0 {
                // Platforms allow about one message per second per chat.
                tokio::time::sleep(SEND_GAP).await;
            }
            if let Err(error) = send(
                &self.inner.api,
                channel.kind,
                &channel.credentials,
                chat,
                &part,
            )
            .await
            {
                tracing::warn!(channel = %channel.id, %error, "could not send a chat message");
                return;
            }
        }
    }
}

// --- People's accounts and picks ------------------------------------------------------------------

/// A fresh one-time link code for `user_id`, shown as `XXXX-XXXX`, replacing their earlier ones.
pub(crate) async fn new_link_code(db: &Db, user_id: &str) -> ApiResult<(String, i64)> {
    let mut bytes = [0_u8; CODE_LEN];
    getrandom::fill(&mut bytes).map_err(ApiError::internal)?;
    let code: String = bytes
        .iter()
        .filter_map(|byte| CODE_ALPHABET.get(usize::from(byte % 32)))
        .map(|&byte| char::from(byte))
        .collect();
    let now = now_millis();
    let expires_at = now + i64::try_from(CODE_TTL.as_millis()).unwrap_or(i64::MAX);
    sqlx::query("DELETE FROM chat_link_codes WHERE user_id = $1 OR expires_at <= $2")
        .bind(user_id)
        .bind(now)
        .execute(db.pool())
        .await?;
    sqlx::query(
        "INSERT INTO chat_link_codes (code_hash, user_id, expires_at, created_at) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(crate::auth::hash_token(&code))
    .bind(user_id)
    .bind(expires_at)
    .bind(now)
    .execute(db.pool())
    .await?;
    let (first, second) = code.split_at(CODE_LEN / 2);
    Ok((format!("{first}-{second}"), expires_at))
}

pub(crate) async fn accounts(db: &Db, user_id: &str) -> ApiResult<Vec<ChatAccount>> {
    Ok(sqlx::query_as(
        "SELECT kind, display_name, created_at FROM chat_accounts WHERE user_id = $1 ORDER BY kind",
    )
    .bind(user_id)
    .fetch_all(db.pool())
    .await?)
}

pub(crate) async fn unlink(db: &Db, user_id: &str, kind: ChannelKind) -> ApiResult<bool> {
    Ok(
        sqlx::query("DELETE FROM chat_accounts WHERE user_id = $1 AND kind = $2")
            .bind(user_id)
            .bind(kind.as_str())
            .execute(db.pool())
            .await?
            .rows_affected()
            > 0,
    )
}

async fn account_owner(db: &Db, kind: ChannelKind, external_id: &str) -> ApiResult<Option<User>> {
    let user_id: Option<String> = sqlx::query_scalar(
        "SELECT user_id FROM chat_accounts WHERE kind = $1 AND external_id = $2",
    )
    .bind(kind.as_str())
    .bind(external_id)
    .fetch_optional(db.pool())
    .await?;
    let Some(id) = user_id else {
        return Ok(None);
    };
    match crate::auth::user_by_id(db, &id).await {
        Ok(user) => Ok(Some(user)),
        Err(ApiError::NotFound) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether the person wants to hear from the agent on their linked accounts.
pub(crate) async fn picked(db: &Db, user_id: &str, agent_id: &str) -> ApiResult<bool> {
    let found: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM chat_picks WHERE user_id = $1 AND agent_id = $2")
            .bind(user_id)
            .bind(agent_id)
            .fetch_optional(db.pool())
            .await?;
    Ok(found.is_some())
}

/// Picks the agent for the person, or drops it.
pub(crate) async fn set_pick(
    db: &Db,
    user_id: &str,
    agent_id: &str,
    picked: bool,
) -> ApiResult<()> {
    if picked {
        sqlx::query(
            "INSERT INTO chat_picks (user_id, agent_id, created_at) VALUES ($1, $2, $3) \
             ON CONFLICT (user_id, agent_id) DO NOTHING",
        )
        .bind(user_id)
        .bind(agent_id)
        .bind(now_millis())
        .execute(db.pool())
        .await?;
    } else {
        sqlx::query("DELETE FROM chat_picks WHERE user_id = $1 AND agent_id = $2")
            .bind(user_id)
            .bind(agent_id)
            .execute(db.pool())
            .await?;
    }
    Ok(())
}

// --- Platforms ------------------------------------------------------------------------------------

async fn verify(
    api: &Api,
    kind: ChannelKind,
    credentials: &Credentials,
) -> Result<BotInfo, String> {
    if credentials.token.trim().is_empty() {
        return Err("Paste the bot's token.".into());
    }
    match kind {
        ChannelKind::Telegram => telegram::verify(api, &credentials.token).await,
        ChannelKind::Discord => discord::verify(api, &credentials.token).await,
        ChannelKind::Slack => slack::verify(api, credentials).await,
    }
}

async fn listen(
    api: &Api,
    kind: ChannelKind,
    credentials: &Credentials,
    sink: &Sink,
    offset: &mut i64,
) -> Result<(), String> {
    match kind {
        ChannelKind::Telegram => telegram::listen(api, &credentials.token, sink, offset).await,
        ChannelKind::Discord => discord::listen(api, &credentials.token, sink).await,
        ChannelKind::Slack => slack::listen(api, credentials, sink).await,
    }
}

async fn send(
    api: &Api,
    kind: ChannelKind,
    credentials: &Credentials,
    chat: &str,
    text: &str,
) -> Result<(), String> {
    match kind {
        ChannelKind::Telegram => telegram::send(api, &credentials.token, chat, text).await,
        ChannelKind::Discord => discord::send(api, &credentials.token, chat, text).await,
        ChannelKind::Slack => slack::send(api, &credentials.token, chat, text).await,
    }
}

/// A request error without its URL, which can carry a bot token (Telegram's always does).
pub(crate) fn describe(error: reqwest::Error) -> String {
    format!("could not reach the platform: {}", error.without_url())
}

// --- Text -----------------------------------------------------------------------------------------

/// The line that heads a chat message to the agent.
fn header(kind: ChannelKind, name: &str, email: &str, reference: &str) -> String {
    let one_line = |text: &str| -> String {
        text.chars()
            .map(|c| if c.is_control() || c == ']' { ' ' } else { c })
            .collect::<String>()
            .trim()
            .to_owned()
    };
    format!(
        "[{} message from {} <{}>, ref {reference}]\n",
        kind.as_str(),
        one_line(name),
        one_line(email)
    )
}

/// The code in a link message: `/start CODE` (Telegram's deep link), `link CODE`, or the code as
/// shown (`XXXX-XXXX`).
fn link_code(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let prefixed = lower
        .strip_prefix("/start ")
        .or_else(|| lower.strip_prefix("link "));
    let code = prefixed.unwrap_or(&lower).trim();
    let as_shown = code.len() == CODE_LEN + 1 && code.as_bytes().get(CODE_LEN / 2) == Some(&b'-');
    if prefixed.is_none() && !as_shown {
        return None;
    }
    let code: String = code
        .chars()
        .filter(|c| *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    (code.len() == CODE_LEN && code.bytes().all(|byte| CODE_ALPHABET.contains(&byte)))
        .then_some(code)
}

/// What the agent answered a chat message.
#[derive(Debug, PartialEq, Eq)]
enum Reply {
    /// The message is not in the history yet: it waits behind other work.
    NotYet,
    /// The agent worked on it but wrote no text.
    Silent,
    Text(String),
}

/// The agent's answer to the message carrying `ref <reference>`: the last assistant text after it
/// and before the next user message.
fn reply_for(history: &[Value], reference: &str) -> Reply {
    let marker = format!("ref {reference}]");
    let Some(start) = history.iter().position(|message| {
        message["role"] == "user" && agents::agui::message_text(message).contains(&marker)
    }) else {
        return Reply::NotYet;
    };
    let mut reply = None;
    for message in history.iter().skip(start + 1) {
        match message["role"].as_str() {
            Some("user") => break,
            Some("assistant") => {
                if message["stopReason"] == "error" {
                    let error = message["errorMessage"]
                        .as_str()
                        .unwrap_or("The model returned an error.");
                    reply = Some(format!("(error) {error}"));
                    continue;
                }
                let text = agents::agui::message_text(message);
                if !text.trim().is_empty() {
                    reply = Some(text.trim().to_owned());
                }
            }
            _ => {}
        }
    }
    reply.map_or(Reply::Silent, Reply::Text)
}

/// The history up to `last`, the last message of the run that settled: without what came after
/// it, which belongs to a run that started before the history was read. All of it when `last` is
/// unknown or missing.
fn completed<'a>(history: &'a [Value], last: Option<&(String, i64)>) -> &'a [Value] {
    let end = last.and_then(|(role, stamp)| {
        history.iter().rposition(|message| {
            message["role"].as_str() == Some(role) && message["timestamp"].as_i64() == Some(*stamp)
        })
    });
    end.and_then(|end| history.get(..=end)).unwrap_or(history)
}

/// `text` in parts of at most `max` UTF-16 code units, which is how Telegram and Discord count
/// a message's length (an emoji counts twice), split at line breaks where it can.
fn split(text: &str, max: usize) -> Vec<String> {
    let mut parts = Vec::new();
    let mut rest = text.trim();
    while rest.encode_utf16().count() > max {
        // The byte index of the first character past `max` units, but at least one character.
        let mut units = 0;
        let cut = rest
            .char_indices()
            .find(|&(_, c)| {
                units += c.len_utf16();
                units > max
            })
            .map_or(rest.len(), |(index, _)| index)
            .max(rest.chars().next().map_or(0, char::len_utf8));
        let head = rest.get(..cut).unwrap_or(rest);
        let end = head.rfind('\n').filter(|&at| at > cut / 2).unwrap_or(cut);
        let (part, tail) = rest.split_at(end);
        parts.push(part.trim_end().to_owned());
        rest = tail.trim_start();
    }
    if !rest.is_empty() {
        parts.push(rest.to_owned());
    }
    parts
}

fn associated_data(space_id: &str, agent_id: &str, kind: ChannelKind) -> String {
    format!("{space_id}/channels/{agent_id}/{}", kind.as_str())
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_link_codes() {
        assert_eq!(link_code("/start ABCD2345"), Some("ABCD2345".into()));
        assert_eq!(link_code("link abcd-2345"), Some("ABCD2345".into()));
        assert_eq!(link_code("ABCD-2345"), Some("ABCD2345".into()));
        assert_eq!(link_code(" abcd-2345 "), Some("ABCD2345".into()));
        // Words that happen to fit are not codes unless sent as one.
        assert_eq!(link_code("ABCD2345"), None);
        assert_eq!(link_code("tomorrow"), None);
        assert_eq!(link_code("/start"), None);
        // 0, O, 1 and I are never in codes.
        assert_eq!(link_code("link ABCD-2340"), None);
    }

    #[test]
    fn finds_the_reply_to_each_message() {
        let user =
            |text: &str| json!({"role": "user", "content": [{"type": "text", "text": text}]});
        let assistant =
            |text: &str| json!({"role": "assistant", "content": [{"type": "text", "text": text}]});
        let history = vec![
            user("[telegram message from A <a@example.com>, ref r1]\nhi"),
            assistant("Looking."),
            json!({"role": "toolResult", "content": []}),
            assistant("Hello!"),
            user("[discord message from B <b@example.com>, ref r2]\nyo"),
            json!({"role": "assistant", "content": [], "stopReason": "error", "errorMessage": "overloaded"}),
            user("[slack message from C <c@example.com>, ref r3]\nhm"),
            user("[slack message from C <c@example.com>, ref r4]\nhello?"),
        ];
        assert_eq!(reply_for(&history, "r1"), Reply::Text("Hello!".into()));
        assert_eq!(
            reply_for(&history, "r2"),
            Reply::Text("(error) overloaded".into())
        );
        assert_eq!(reply_for(&history, "r3"), Reply::Silent);
        assert_eq!(reply_for(&history, "r4"), Reply::Silent);
        assert_eq!(reply_for(&history, "r5"), Reply::NotYet);
    }

    #[test]
    fn leaves_out_the_run_after_the_settle() {
        let history = vec![
            json!({"role": "user", "timestamp": 10, "content": "[telegram message from A <a@example.com>, ref r1]\nhi"}),
            json!({"role": "assistant", "timestamp": 20, "content": [{"type": "text", "text": "Done."}]}),
            json!({"role": "user", "timestamp": 40, "content": "[telegram message from A <a@example.com>, ref r2]\nmore"}),
            json!({"role": "assistant", "timestamp": 50, "content": [{"type": "text", "text": "Let me look…"}]}),
        ];
        let settled = completed(&history, Some(&("assistant".to_owned(), 20)));
        assert_eq!(reply_for(settled, "r1"), Reply::Text("Done.".into()));
        // The next run's message and its unfinished text wait for that run's own settle.
        assert_eq!(reply_for(settled, "r2"), Reply::NotYet);
        // Stamped in the same millisecond as the last message: still the next run's.
        let mut same_ms = history.clone();
        same_ms[2]["timestamp"] = json!(20);
        let settled = completed(&same_ms, Some(&("assistant".to_owned(), 20)));
        assert_eq!(reply_for(settled, "r2"), Reply::NotYet);
        // Without a known last message, all of it counts.
        assert_eq!(
            reply_for(completed(&history, None), "r2"),
            Reply::Text("Let me look…".into())
        );
    }

    #[test]
    fn splits_long_text() {
        assert_eq!(split("short", 10), vec!["short"]);
        assert_eq!(split("aaaa\nbbbb\ncccc", 10), vec!["aaaa\nbbbb", "cccc"]);
        assert_eq!(split("abcdefghij12", 5), vec!["abcde", "fghij", "12"]);
        assert_eq!(split("ééééé", 2), vec!["éé", "éé", "é"]);
        // Emoji are two UTF-16 units each, as Discord and Telegram count them.
        let emoji = "😀".repeat(1500);
        let parts = split(&emoji, ChannelKind::Discord.max_message());
        assert_eq!(parts.len(), 2);
        assert!(parts.iter().all(|part| part.encode_utf16().count() <= 1900));
        assert_eq!(parts.concat(), emoji);
    }

    #[test]
    fn headers_keep_to_one_line() {
        assert_eq!(
            header(ChannelKind::Slack, "Ann]\nB", "a@example.com", "r"),
            "[slack message from Ann  B <a@example.com>, ref r]\n"
        );
    }
}
