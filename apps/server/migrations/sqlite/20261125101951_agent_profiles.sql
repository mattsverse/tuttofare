-- SQLite
-- What the agent is for, shown to the person. The agent can change it with its set_description tool.
ALTER TABLE agents ADD COLUMN description TEXT NOT NULL DEFAULT '';
-- A DiceBear avatar: a style id (such as bottts-neutral) and a seed. The web app draws it.
ALTER TABLE agents ADD COLUMN avatar_style TEXT NOT NULL DEFAULT 'bottts-neutral';
ALTER TABLE agents ADD COLUMN avatar_seed TEXT NOT NULL DEFAULT '';
UPDATE agents SET avatar_seed = id;
