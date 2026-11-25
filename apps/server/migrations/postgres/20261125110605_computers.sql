-- Postgres: the same change as sqlite/20261125110605_computers.sql
-- A Linux box an agent can use, one per agent at most. The provider (such as docker) runs it; Concierge
-- wakes it on use and puts it to sleep when idle.
CREATE TABLE computers (
    id TEXT PRIMARY KEY NOT NULL,
    agent_id TEXT NOT NULL UNIQUE REFERENCES agents (id) ON DELETE CASCADE,
    -- Which provider runs the box: docker.
    provider TEXT NOT NULL,
    -- What the box boots from. For docker, an image reference such as ubuntu:24.04.
    image TEXT NOT NULL,
    -- The provider's handle for the box (for docker, the container name). NULL until first woken.
    provider_ref TEXT,
    -- The last state Concierge saw. The provider is the source of truth.
    state TEXT NOT NULL CHECK (state IN ('asleep', 'awake')),
    -- Minutes without use before the box goes to sleep; 0 keeps it awake.
    auto_sleep_minutes BIGINT NOT NULL,
    last_active_at BIGINT,
    last_error TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);

CREATE INDEX computers_state ON computers (state);
