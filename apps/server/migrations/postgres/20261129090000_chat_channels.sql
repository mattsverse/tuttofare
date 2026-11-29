-- Postgres: the same change as sqlite/20261129090000_chat_channels.sql
-- Chat channels: each agent may have its own bot on Telegram, Discord and Slack. People link their own
-- account on each platform once, then pick the agents that may answer them there.
CREATE TABLE agent_channels (
    id TEXT PRIMARY KEY NOT NULL,
    agent_id TEXT NOT NULL REFERENCES agents (id) ON DELETE CASCADE,
    -- `telegram`, `discord` or `slack`.
    kind TEXT NOT NULL,
    -- The bot's tokens as JSON, encrypted with the agent's space.
    credentials TEXT NOT NULL,
    -- The platform's id for the bot (for Slack `<team>:<bot user>`): one bot serves one agent.
    bot_id TEXT NOT NULL,
    -- How people find it, such as `@scout_bot`.
    bot_name TEXT NOT NULL,
    -- A link that opens a chat with it, when the platform has one.
    bot_url TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    UNIQUE (agent_id, kind),
    UNIQUE (kind, bot_id)
);

-- A person's own account on a chat platform. Messages from accounts nobody linked reach no agent.
CREATE TABLE chat_accounts (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    -- The platform's user id (for Slack `<team>:<user>`).
    external_id TEXT NOT NULL,
    -- Their name on the platform, as it was when they linked.
    display_name TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    UNIQUE (user_id, kind),
    UNIQUE (kind, external_id)
);

-- One-time codes that link the account which sends one to a bot. Only the SHA-256 is stored.
CREATE TABLE chat_link_codes (
    code_hash TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    expires_at BIGINT NOT NULL,
    created_at BIGINT NOT NULL
);

CREATE INDEX chat_link_codes_user_id ON chat_link_codes (user_id);

-- The agents each person wants to hear from on their linked accounts.
CREATE TABLE chat_picks (
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    agent_id TEXT NOT NULL REFERENCES agents (id) ON DELETE CASCADE,
    created_at BIGINT NOT NULL,
    PRIMARY KEY (user_id, agent_id)
);

CREATE INDEX chat_picks_agent_id ON chat_picks (agent_id);
