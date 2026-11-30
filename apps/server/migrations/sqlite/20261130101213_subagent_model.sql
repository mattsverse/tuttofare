-- SQLite
-- The model this agent's sub-agents start on when spawn_subagent names none. Empty: the agent's own.
ALTER TABLE agents ADD COLUMN subagent_model TEXT NOT NULL DEFAULT '';
