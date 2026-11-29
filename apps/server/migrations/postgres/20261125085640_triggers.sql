-- Postgres: the same change as sqlite/20261125085640_triggers.sql
-- Ways to send an agent a message without a person: on a schedule, or when a webhook is called.
CREATE TABLE triggers (
    id TEXT PRIMARY KEY NOT NULL,
    agent_id TEXT NOT NULL REFERENCES agents (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('schedule', 'webhook')),
    -- What the agent receives. A webhook appends its request body.
    message TEXT NOT NULL,
    -- schedule: a 5-field cron expression evaluated in an IANA time zone.
    schedule TEXT,
    timezone TEXT,
    -- webhook: SHA-256 of the secret token in the webhook URL.
    token_hash TEXT UNIQUE,
    -- 1 or 0.
    enabled BIGINT NOT NULL,
    next_run_at BIGINT,
    last_run_at BIGINT,
    last_result TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);

CREATE INDEX triggers_agent_id ON triggers (agent_id);
CREATE INDEX triggers_next_run_at ON triggers (next_run_at);
