-- Postgres: the same change as sqlite/20261126130925_connector_catalog.sql
-- Connectors installed from the catalog remember which entry and version they came from.
ALTER TABLE connectors ADD COLUMN catalog_id TEXT;
ALTER TABLE connectors ADD COLUMN catalog_version BIGINT;
