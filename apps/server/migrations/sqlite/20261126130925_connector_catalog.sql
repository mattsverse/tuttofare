-- SQLite
-- Connectors installed from the catalog remember which entry and version they came from.
ALTER TABLE connectors ADD COLUMN catalog_id TEXT;
ALTER TABLE connectors ADD COLUMN catalog_version BIGINT;
