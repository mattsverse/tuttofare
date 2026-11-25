-- no-transaction
-- SQLite
-- Spaces own agents, connectors, secrets and custom providers. People join them as owners or
-- members, and agents only see the agents of their own space.
--
-- Moving `owner_id` from users to spaces rebuilds four tables that other tables reference. SQLite
-- cannot turn foreign keys off inside a transaction (dropping a referenced table would cascade), so
-- this migration runs without sqlx's transaction and opens its own.
PRAGMA foreign_keys = OFF;
BEGIN;

CREATE TABLE spaces (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    -- The provider new computers use, such as docker or boat. NULL picks the first one available.
    computer_provider TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);

CREATE TABLE space_members (
    space_id TEXT NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    -- Owners manage the space, its members, connectors, secrets and providers. Members use them.
    role TEXT NOT NULL CHECK (role IN ('owner', 'member')),
    created_at BIGINT NOT NULL,
    PRIMARY KEY (space_id, user_id)
);

CREATE INDEX space_members_user_id ON space_members (user_id);

-- One-time links that let someone join a space, creating their account if they have none.
CREATE TABLE space_invites (
    id TEXT PRIMARY KEY NOT NULL,
    space_id TEXT NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    -- The role the person gets on joining.
    role TEXT NOT NULL CHECK (role IN ('owner', 'member')),
    -- SHA-256 of the secret token in the link.
    token_hash TEXT NOT NULL UNIQUE,
    created_by TEXT REFERENCES users (id) ON DELETE SET NULL,
    created_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL
);

CREATE INDEX space_invites_space_id ON space_invites (space_id);

-- Each person's things move to a space of their own that has the person's id, so values encrypted
-- with the owner's id as associated data still decrypt.
INSERT INTO spaces (id, name, computer_provider, created_at, updated_at)
SELECT id, 'Personal', computer_provider, created_at, created_at FROM users;

INSERT INTO space_members (space_id, user_id, role, created_at)
SELECT id, id, 'owner', created_at FROM users;

ALTER TABLE users DROP COLUMN computer_provider;

CREATE TABLE agents_new (
    id TEXT PRIMARY KEY NOT NULL,
    space_id TEXT NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    -- `provider/model-id`, passed to `pi --model`.
    model TEXT NOT NULL,
    -- Appended to the system prompt.
    instructions TEXT NOT NULL,
    -- Whether the agent should be running. The server restores this on start.
    desired_state TEXT NOT NULL CHECK (desired_state IN ('running', 'stopped')),
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    -- What the agent is for, shown to the person. The agent can change it with set_description.
    description TEXT NOT NULL DEFAULT '',
    -- A DiceBear avatar: a style id (such as bottts-neutral) and a seed. The web app draws it.
    avatar_style TEXT NOT NULL DEFAULT 'bottts-neutral',
    avatar_seed TEXT NOT NULL DEFAULT '',
    -- Sub-agents: the agent that started it. NULL for agents a person made.
    parent_id TEXT REFERENCES agents (id) ON DELETE CASCADE,
    -- What the parent asked the sub-agent to do, in a line. Empty for top-level agents.
    task TEXT NOT NULL DEFAULT '',
    -- Sub-agents only: working, done, failed or cancelled.
    task_state TEXT,
    -- Sub-agents only: the last report sent to the parent, and when.
    task_result TEXT,
    task_finished_at BIGINT,
    -- How many sub-agents this agent may have running at once. 0 turns sub-agents off.
    max_subagents BIGINT NOT NULL DEFAULT 5
);

INSERT INTO agents_new (id, space_id, name, model, instructions, desired_state, created_at,
    updated_at, description, avatar_style, avatar_seed, parent_id, task, task_state, task_result,
    task_finished_at, max_subagents)
SELECT id, owner_id, name, model, instructions, desired_state, created_at, updated_at, description,
    avatar_style, avatar_seed, parent_id, task, task_state, task_result, task_finished_at,
    max_subagents
FROM agents;

DROP TABLE agents;
ALTER TABLE agents_new RENAME TO agents;

CREATE INDEX agents_space_id ON agents (space_id);
CREATE INDEX agents_parent_id ON agents (parent_id);

-- Encrypted environment variables (provider API keys) for the space's agents.
CREATE TABLE secrets_new (
    id TEXT PRIMARY KEY NOT NULL,
    space_id TEXT NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    -- base64(nonce || XChaCha20-Poly1305 ciphertext)
    ciphertext TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    UNIQUE (space_id, name)
);

INSERT INTO secrets_new (id, space_id, name, ciphertext, created_at, updated_at)
SELECT id, owner_id, name, ciphertext, created_at, updated_at FROM secrets;

DROP TABLE secrets;
ALTER TABLE secrets_new RENAME TO secrets;

-- OpenAI-compatible endpoints (Ollama, LM Studio, vLLM, a proxy …) the space's agents can use.
CREATE TABLE custom_providers_new (
    id TEXT PRIMARY KEY NOT NULL,
    space_id TEXT NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    -- The provider id in `provider/model`, such as `ollama`.
    slug TEXT NOT NULL,
    name TEXT NOT NULL,
    base_url TEXT NOT NULL,
    -- base64(nonce || XChaCha20-Poly1305 ciphertext), or NULL for endpoints without a key.
    api_key_ciphertext TEXT,
    -- JSON array of model ids.
    models TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    UNIQUE (space_id, slug)
);

INSERT INTO custom_providers_new (id, space_id, slug, name, base_url, api_key_ciphertext, models,
    created_at, updated_at)
SELECT id, owner_id, slug, name, base_url, api_key_ciphertext, models, created_at, updated_at
FROM custom_providers;

DROP TABLE custom_providers;
ALTER TABLE custom_providers_new RENAME TO custom_providers;

-- MCP servers a space connects once and turns on for some of its agents. Agents reach them through
-- Concierge, which adds the credentials, so no credential enters an agent's process. One sign-in
-- serves the whole space.
CREATE TABLE connectors_new (
    id TEXT PRIMARY KEY NOT NULL,
    space_id TEXT NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    -- The server name pi sees: its tools are named mcp__<slug>__<tool>.
    slug TEXT NOT NULL,
    name TEXT NOT NULL,
    -- The streamable HTTP endpoint, such as https://mcp.example.com/mcp.
    url TEXT NOT NULL,
    -- One sentence for the agent: what the server offers.
    description TEXT NOT NULL,
    -- How tools reach the model in pi: codemode, deferred or direct.
    exposure TEXT NOT NULL CHECK (exposure IN ('codemode', 'deferred', 'direct')),
    auth_kind TEXT NOT NULL CHECK (auth_kind IN ('none', 'headers', 'oauth')),
    -- JSON array of the names of the headers sent with every request. Values are in credentials.
    header_names TEXT NOT NULL,
    -- OAuth: a client registered by hand, and the scopes to ask for. Both optional.
    oauth_client_id TEXT,
    oauth_scope TEXT,
    -- OAuth: when someone last signed in. NULL until they do, and after signing out.
    oauth_authorized_at BIGINT,
    -- base64(nonce || XChaCha20-Poly1305 ciphertext) of a JSON document: header values, the
    -- OAuth client secret and tokens.
    credentials_ciphertext TEXT,
    -- Why the last attempt to authenticate failed, such as a refresh the server refused.
    auth_error TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    UNIQUE (space_id, slug)
);

INSERT INTO connectors_new (id, space_id, slug, name, url, description, exposure, auth_kind,
    header_names, oauth_client_id, oauth_scope, oauth_authorized_at, credentials_ciphertext,
    auth_error, created_at, updated_at)
SELECT id, owner_id, slug, name, url, description, exposure, auth_kind, header_names,
    oauth_client_id, oauth_scope, oauth_authorized_at, credentials_ciphertext, auth_error,
    created_at, updated_at
FROM connectors;

DROP TABLE connectors;
ALTER TABLE connectors_new RENAME TO connectors;

COMMIT;
PRAGMA foreign_keys = ON;
