-- Postgres: the same change as sqlite/20261129082801_builtin_provider_settings.sql
-- How a space reaches one of pi's built-in providers, beyond its key (a secret named after pi's
-- variable). A provider without a row uses pi's defaults.
CREATE TABLE builtin_provider_settings (
    space_id TEXT NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    -- The pi provider id, such as `anthropic`.
    provider TEXT NOT NULL,
    -- Where pi sends the provider's requests instead of its own API, such as a proxy or gateway
    -- that speaks the same API.
    base_url TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    PRIMARY KEY (space_id, provider)
);
