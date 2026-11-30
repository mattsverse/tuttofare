-- Postgres: the same change as sqlite/20261130164953_passkeys.sql
-- Passkeys people sign in with. `passkey` is webauthn-rs's JSON for the credential: its public key and
-- signature counter.
CREATE TABLE passkeys (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    -- base64url without padding: how a sign-in names the credential it used.
    credential_id TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    passkey TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    last_used_at BIGINT
);

CREATE INDEX passkeys_user_id ON passkeys (user_id);
