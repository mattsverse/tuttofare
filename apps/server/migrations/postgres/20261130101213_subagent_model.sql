-- Postgres: the same change as sqlite/20261130101213_subagent_model.sql
-- The model this agent's sub-agents start on when spawn_subagent names none. Empty: the agent's own.
ALTER TABLE agents ADD COLUMN subagent_model TEXT NOT NULL DEFAULT '';
