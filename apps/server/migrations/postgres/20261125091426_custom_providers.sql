-- Postgres: the same change as sqlite/20261125091426_custom_providers.sql
-- OpenAI-compatible endpoints (Ollama, LM Studio, vLLM, a proxy …) a user's agents can use.
CREATE TABLE custom_providers (
    id TEXT PRIMARY KEY NOT NULL,
    owner_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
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
    UNIQUE (owner_id, slug)
);
