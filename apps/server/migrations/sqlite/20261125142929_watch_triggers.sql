-- SQLite
-- Watches: triggers that check something on an interval and message the agent when it changes.
-- SQLite cannot change a CHECK constraint, so the table is rebuilt. Nothing references it.
CREATE TABLE triggers_new (
    id TEXT PRIMARY KEY NOT NULL,
    agent_id TEXT NOT NULL REFERENCES agents (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('schedule', 'webhook', 'watch')),
    -- What the agent receives. A webhook appends its request body, a watch what changed.
    message TEXT NOT NULL,
    -- schedule: a 5-field cron expression evaluated in an IANA time zone.
    schedule TEXT,
    timezone TEXT,
    -- webhook: SHA-256 of the secret token in the webhook URL.
    token_hash TEXT UNIQUE,
    -- watch: what to check and how often, as JSON.
    watch TEXT,
    -- watch: what the last check saw (the text, or `sha256:…` when it is large).
    watch_snapshot TEXT,
    -- 1 or 0.
    enabled BIGINT NOT NULL,
    next_run_at BIGINT,
    last_run_at BIGINT,
    last_result TEXT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);

INSERT INTO triggers_new (id, agent_id, name, kind, message, schedule, timezone, token_hash, enabled,
    next_run_at, last_run_at, last_result, created_at, updated_at)
SELECT id, agent_id, name, kind, message, schedule, timezone, token_hash, enabled, next_run_at,
    last_run_at, last_result, created_at, updated_at
FROM triggers;

DROP TABLE triggers;
ALTER TABLE triggers_new RENAME TO triggers;

CREATE INDEX triggers_agent_id ON triggers (agent_id);
CREATE INDEX triggers_next_run_at ON triggers (next_run_at);
