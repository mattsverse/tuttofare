-- Postgres: the same change as sqlite/20261128150428_skills.sql
-- Skills: instructions an agent loads when a task calls for them (Agent Skills, SKILL.md). A space
-- keeps a library of them; people and agents write them, and each agent uses the ones turned on
-- for it.
CREATE TABLE skills (
    id TEXT PRIMARY KEY NOT NULL,
    space_id TEXT NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    -- The Agent Skills name: lowercase letters, digits and single hyphens, up to 64 characters.
    name TEXT NOT NULL,
    -- What the skill does and when to use it, shown to the model. Up to 1024 characters.
    description TEXT NOT NULL,
    -- The Markdown instructions after the front matter of SKILL.md.
    body TEXT NOT NULL,
    -- The agent that saved it, when an agent did. Such an agent may change or delete it.
    created_by_agent_id TEXT REFERENCES agents (id) ON DELETE SET NULL,
    -- The person who made it, when a person did.
    created_by_user_id TEXT REFERENCES users (id) ON DELETE SET NULL,
    -- When a person chose "Always allow": agents use it without asking. NULL asks before each use.
    always_allowed_at BIGINT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    UNIQUE (space_id, name)
);

CREATE INDEX skills_created_by_agent_id ON skills (created_by_agent_id);

-- Which skills each agent uses.
CREATE TABLE agent_skills (
    agent_id TEXT NOT NULL REFERENCES agents (id) ON DELETE CASCADE,
    skill_id TEXT NOT NULL REFERENCES skills (id) ON DELETE CASCADE,
    created_at BIGINT NOT NULL,
    PRIMARY KEY (agent_id, skill_id)
);

CREATE INDEX agent_skills_skill_id ON agent_skills (skill_id);
