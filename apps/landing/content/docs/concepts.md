---
title: Concepts
description: "The handful of ideas Tuttofare is built from, and how they fit together."
group: Get started
order: 3
---

## Space

A space is the unit of sharing. It owns agents, connectors, secrets, model providers and computer
settings. People belong to a space as an **owner** or a **member**. Anything in a space you do not belong
to answers 404, and agents only see and message agents of their own space.
[More on spaces](/docs/spaces).

## Agent

An agent is a configuration (name, description, avatar, model, instructions) plus a pi process kept
running by the server. It has three folders on disk: its home (pi settings and instructions), its working
directory, and its conversation history. A restart resumes the conversation.
[More on agents](/docs/agents).

## Secret

A secret is an environment variable given to a space's agents when they start, such as
`ANTHROPIC_API_KEY`. A space keeps its secrets on the server, encrypted and never read back, or reads them
from Infisical. [More on secrets](/docs/secrets).

## Provider

A provider supplies models. Built-in providers are the API-key providers pi supports; you can add
OpenAI-compatible endpoints of your own. Agents name their model as `provider/model`.
[More on providers](/docs/providers).

## Computer

An optional Linux box per agent, on Docker or boat.dev. It sleeps when unused and keeps its files. Agents
use it through tools; people can watch its screen and take control.
[More on computers](/docs/computers).

## Connector

An MCP server an owner adds to the space once. Members switch it on per agent. The agent reaches it
through Tuttofare, which adds the credentials, so the agent never holds them.
[More on connectors](/docs/connectors).

## Skill

Instructions for a kind of task, kept in the space's library. Members switch skills on per agent, and agents
save skills of their own as they learn, once a person approves. An agent reads a skill only when a task calls
for it, and asks before it does unless the skill is always allowed.
[More on skills](/docs/skills).

## Trigger

Something that messages an agent without a person: a **schedule** (cron), a **webhook** (a secret URL), or
a **watch** (a check on an interval that fires when the result changes).
[More on triggers](/docs/triggers).

## Sub-agent

A helper an agent starts for a long or parallel task. It shares the parent's working directory and
computer and reports back to the parent when it is done.
