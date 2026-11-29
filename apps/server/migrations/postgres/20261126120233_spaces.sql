-- Postgres: the same change as sqlite/20261126120233_spaces.sql
-- Spaces own agents, connectors, secrets and custom providers. People join them as owners or
-- members, and agents only see the agents of their own space.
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

-- Unique constraints on (owner_id, …) follow the renamed column; only their names change.
ALTER TABLE agents DROP CONSTRAINT agents_owner_id_fkey;
ALTER TABLE agents RENAME COLUMN owner_id TO space_id;
ALTER TABLE agents ADD CONSTRAINT agents_space_id_fkey
    FOREIGN KEY (space_id) REFERENCES spaces (id) ON DELETE CASCADE;
ALTER INDEX agents_owner_id RENAME TO agents_space_id;

ALTER TABLE secrets DROP CONSTRAINT secrets_owner_id_fkey;
ALTER TABLE secrets RENAME COLUMN owner_id TO space_id;
ALTER TABLE secrets ADD CONSTRAINT secrets_space_id_fkey
    FOREIGN KEY (space_id) REFERENCES spaces (id) ON DELETE CASCADE;
ALTER TABLE secrets RENAME CONSTRAINT secrets_owner_id_name_key TO secrets_space_id_name_key;

ALTER TABLE custom_providers DROP CONSTRAINT custom_providers_owner_id_fkey;
ALTER TABLE custom_providers RENAME COLUMN owner_id TO space_id;
ALTER TABLE custom_providers ADD CONSTRAINT custom_providers_space_id_fkey
    FOREIGN KEY (space_id) REFERENCES spaces (id) ON DELETE CASCADE;
ALTER TABLE custom_providers RENAME CONSTRAINT custom_providers_owner_id_slug_key
    TO custom_providers_space_id_slug_key;

ALTER TABLE connectors DROP CONSTRAINT connectors_owner_id_fkey;
ALTER TABLE connectors RENAME COLUMN owner_id TO space_id;
ALTER TABLE connectors ADD CONSTRAINT connectors_space_id_fkey
    FOREIGN KEY (space_id) REFERENCES spaces (id) ON DELETE CASCADE;
ALTER TABLE connectors RENAME CONSTRAINT connectors_owner_id_slug_key TO connectors_space_id_slug_key;
