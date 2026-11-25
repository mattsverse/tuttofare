-- Postgres: the same change as sqlite/20261125142929_watch_triggers.sql
-- Watches: triggers that check something on an interval and message the agent when it changes.
ALTER TABLE triggers DROP CONSTRAINT triggers_kind_check;
ALTER TABLE triggers ADD CONSTRAINT triggers_kind_check CHECK (kind IN ('schedule', 'webhook', 'watch'));
-- watch: what to check and how often, as JSON.
ALTER TABLE triggers ADD COLUMN watch TEXT;
-- watch: what the last check saw (the text, or `sha256:…` when it is large).
ALTER TABLE triggers ADD COLUMN watch_snapshot TEXT;
