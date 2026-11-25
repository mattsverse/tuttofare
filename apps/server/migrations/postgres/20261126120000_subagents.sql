-- Postgres: the same change as sqlite/20261126120000_subagents.sql
-- Sub-agents: agents another agent started for one task. NULL for agents a person made. Deleting
-- the parent deletes its sub-agents.
ALTER TABLE agents ADD COLUMN parent_id TEXT REFERENCES agents (id) ON DELETE CASCADE;
-- What the parent asked the sub-agent to do, in a line. Empty for top-level agents.
ALTER TABLE agents ADD COLUMN task TEXT NOT NULL DEFAULT '';
-- Sub-agents only: working, done, failed or cancelled.
ALTER TABLE agents ADD COLUMN task_state TEXT;
-- Sub-agents only: the last report sent to the parent, and when.
ALTER TABLE agents ADD COLUMN task_result TEXT;
ALTER TABLE agents ADD COLUMN task_finished_at BIGINT;
-- How many sub-agents this agent may have running at once. 0 turns sub-agents off.
ALTER TABLE agents ADD COLUMN max_subagents BIGINT NOT NULL DEFAULT 5;
CREATE INDEX agents_parent_id ON agents (parent_id);
