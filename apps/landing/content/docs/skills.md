---
title: Skills
description: "Teach agents how to do a kind of task, and let them save what they learn."
group: Use
order: 6
---

A skill is a set of instructions for a kind of task, such as how to ship a release or write the weekly
report. Tuttofare uses the [Agent Skills](https://agentskills.io/specification) format: a name, a
description that says what the skill does and when to use it, and Markdown instructions.

An agent sees the name and description of every skill turned on for it, and reads the instructions only when
a task calls for them, so skills cost little until they are used.

## The space's library

Each space keeps its skills in **Settings → Skills**. Any member can add, edit and delete them, then switch
them on per agent from the agent's panel. Names use lowercase letters, digits and single hyphens
(`release-notes`), are unique in the space, and can have up to 64 characters; descriptions up to 1024.

## Agents save their own

Agents have three tools for skills:

- `list_skills` shows the space's skills, which ones the agent uses, and which ones it saved;
- `save_skill` saves a skill. A new name makes a skill that is switched on for that agent; the name of a skill
  the agent saved replaces it;
- `delete_skill` deletes a skill the agent saved.

Each save or delete waits for a person to approve it in the agent's conversation, showing what the agent
wants to save. An agent can change or delete only the skills it saved. Skills people wrote, or other agents
saved, are theirs. A skill an agent saves joins the space's library, so people can review it, edit it, or switch it on
for other agents. Sub-agents get the skills of the agent that started them, and cannot save any.

## Teach a task by showing it

On a computer with a screen, you can also show the agent a task and have it write the skill: see
[Teach](/docs/computers#teach). Its draft waits in the conversation until you save or discard it.

## Confirming each use

Before an agent loads a skill, it asks in its conversation, and its run waits for an answer:

- **Allow** lets it use the skill for the rest of this piece of work.
- **Always allow** lets every agent of the space use the skill without asking. Take it back with
  **Ask before use** in **Settings → Skills**.
- **Deny** tells the agent to carry on without it.

A sub-agent asks in its own conversation; the sub-agents list of the agent that started it shows that it
needs your input. The check happens when the
agent loads the skill's instructions the usual way; it is not a sandbox, so give agents only skills you are
comfortable with them following.

## Changes without restarts

Tuttofare writes an agent's skills to `~/.pi/agent/skills/<name>/SKILL.md` in its home when it starts and
whenever they change; Tuttofare owns that directory, so files written there by hand are replaced. An edited
skill takes effect the next time the agent reads it. Added, renamed and deleted skills show up once the agent
finishes its current work, without a restart.
