-- Postgres: the same change as sqlite/20261125135804_connectors.sql
-- MCP servers a user connects once and turns on for some of their agents. Agents reach them through
-- Concierge, which adds the credentials, so no credential enters an agent's process.
CREATE TABLE connectors (
    id TEXT PRIMARY KEY NOT NULL,
    owner_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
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
    -- OAuth: when the person last signed in. NULL until they do, and after signing out.
    oauth_authorized_at BIGINT,
    -- base64(nonce || XChaCha20-Poly1305 ciphertext) of a JSON document: header values, the
    -- OAuth client secret and tokens.
    credentials_ciphertext TEXT,
    -- Why the last attempt to authenticate failed, such as a refresh the server refused.
    auth_error TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    UNIQUE (owner_id, slug)
);

-- Which connectors each agent uses.
CREATE TABLE agent_connectors (
    agent_id TEXT NOT NULL REFERENCES agents (id) ON DELETE CASCADE,
    connector_id TEXT NOT NULL REFERENCES connectors (id) ON DELETE CASCADE,
    created_at BIGINT NOT NULL,
    PRIMARY KEY (agent_id, connector_id)
);

CREATE INDEX agent_connectors_connector ON agent_connectors (connector_id);
