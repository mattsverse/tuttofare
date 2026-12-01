-- Postgres: the same change as sqlite/20261130180000_subagent_computer.sql
-- Sub-agents only: `separate` when it runs on a computer and working directory of its own, deleted
-- with it; `shared` when it uses those of the agent that started it.
ALTER TABLE agents ADD COLUMN computer TEXT NOT NULL DEFAULT 'shared';
-- Sub-agents only: when its parent last gave it work (epoch milliseconds), so a report of a run
-- that settled before then does not mark that work done.
ALTER TABLE agents ADD COLUMN task_assigned_at BIGINT NOT NULL DEFAULT 0;
