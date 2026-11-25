-- Postgres: the same change as sqlite/20261126090000_default_computer_provider.sql
-- The provider a person's new computers use, such as docker or boat. NULL picks the first one
-- available to them.
ALTER TABLE users ADD COLUMN computer_provider TEXT;
