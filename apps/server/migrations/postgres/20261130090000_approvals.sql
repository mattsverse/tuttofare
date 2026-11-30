-- Postgres: the same change as sqlite/20261130090000_approvals.sql
-- Changes an agent asks to make that wait for a person (an owner of the space) to approve or
-- reject them. Nothing is applied until then; the agent is told the decision as a message.
CREATE TABLE approvals (
    id TEXT PRIMARY KEY NOT NULL,
    space_id TEXT NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    agent_id TEXT NOT NULL REFERENCES agents (id) ON DELETE CASCADE,
    -- What it changes, such as `trigger`.
    kind TEXT NOT NULL,
    -- `create`, `update` or `delete`.
    action TEXT NOT NULL,
    -- What it is about, such as a trigger id: a newer request with the same subject from the same
    -- agent replaces a pending one. NULL never replaces.
    subject TEXT,
    -- What the agent asks to do, as in `create the schedule “Digest”`.
    summary TEXT NOT NULL,
    -- Anything else the person should know before deciding.
    note TEXT,
    -- JSON: the rows the person sees, each with a label and its value before and after.
    fields TEXT NOT NULL,
    -- JSON: what is applied on approval, read by the kind's own code.
    payload TEXT NOT NULL,
    -- `pending`, `approved`, `rejected`, `withdrawn`, `replaced` or `failed`.
    status TEXT NOT NULL,
    -- Why it was rejected (optional) or failed.
    reason TEXT,
    decided_by TEXT REFERENCES users (id) ON DELETE SET NULL,
    decided_at BIGINT,
    -- The message that tells the agent the decision, when it was delivered, and when a delivery
    -- started (a claim, taken over once it is old). Delivery is retried whenever the agent starts.
    notice TEXT,
    notified_at BIGINT,
    notifying_at BIGINT,
    -- When it went into the queue of an agent that was busy. Such a notice counts as delivered once
    -- the conversation a fresh process resumes has it, and is sent again if not.
    queued_at BIGINT,
    created_at BIGINT NOT NULL
);

CREATE INDEX approvals_space_id_status ON approvals (space_id, status);
CREATE INDEX approvals_agent_id_subject ON approvals (agent_id, subject);
