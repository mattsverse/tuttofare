-- Postgres: the same change as sqlite/20261125074516_agents.sql
CREATE TABLE agents (
    id TEXT PRIMARY KEY NOT NULL,
    owner_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    -- `provider/model-id`, passed to `pi --model`.
    model TEXT NOT NULL,
    -- Appended to the system prompt.
    instructions TEXT NOT NULL,
    -- Whether the agent should be running. The server restores this on start.
    desired_state TEXT NOT NULL CHECK (desired_state IN ('running', 'stopped')),
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);

CREATE INDEX agents_owner_id ON agents (owner_id);

-- Encrypted environment variables (provider API keys) for the owner's agents.
CREATE TABLE secrets (
    id TEXT PRIMARY KEY NOT NULL,
    owner_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    -- base64(nonce || XChaCha20-Poly1305 ciphertext)
    ciphertext TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    UNIQUE (owner_id, name)
);
