-- Postgres: the same change as sqlite/20261128172052_secret_sources.sql
-- Where a space's agent secrets come from. A space without a row keeps them in the `secrets` table;
-- a space with one reads them from an external secret manager, read-only, and that manager is
-- the only place its agents get secrets from. Server-only secrets (boat.dev) stay in `secrets`.
CREATE TABLE secret_sources (
    space_id TEXT PRIMARY KEY NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    -- The manager: `infisical`.
    kind TEXT NOT NULL,
    -- JSON: where to read, such as the site URL, project, environment and path. No secrets.
    config TEXT NOT NULL,
    -- base64(nonce || XChaCha20-Poly1305 ciphertext) of the credential that signs in to it, such
    -- as a machine identity's client secret.
    credential_ciphertext TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);

-- An endpoint's key is now one of the space's secrets, named here, so it comes from whichever
-- source the space uses. Stored keys are dropped: enter them again as secrets.
ALTER TABLE custom_providers DROP COLUMN api_key_ciphertext;
ALTER TABLE custom_providers ADD COLUMN api_key_secret TEXT;
