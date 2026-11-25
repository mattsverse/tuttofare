-- SQLite
-- The provider a person's new computers use, such as docker or boat. NULL picks the first one
-- available to them.
ALTER TABLE users ADD COLUMN computer_provider TEXT;
