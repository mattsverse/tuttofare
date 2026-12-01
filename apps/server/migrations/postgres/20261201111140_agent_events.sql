-- Postgres: the same change as sqlite/20261201111140_agent_events.sql
-- Each agent's conversation as the AG-UI events its stream serves (`GET /api/v1/agents/{id}/events`),
-- so readers resume from an offset across reconnects and restarts. Rows before the latest
-- `MESSAGES_SNAPSHOT` are deleted when it is written: the snapshot stands for them.
CREATE TABLE agent_events (
    agent_id TEXT NOT NULL REFERENCES agents (id) ON DELETE CASCADE,
    -- The event's position, from 1. Offsets are this, zero-padded.
    seq BIGINT NOT NULL,
    -- The event as JSON.
    event TEXT NOT NULL,
    -- Snapshots only: a JSON array of the events that follow it for a reader starting before it
    -- (the run open then, or the questions waiting for an answer).
    catch_up TEXT,
    PRIMARY KEY (agent_id, seq)
);
