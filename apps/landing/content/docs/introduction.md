---
title: Introduction
description: "Tuttofare runs persistent AI agents on your own server. This guide covers installing it, running it in production and using what it offers."
group: Get started
order: 1
---

Tuttofare (Italian for "the one who does a bit of everything") is a self-hosted server for **persistent
agents**. Each agent is a long-running process with its own instructions, files, conversation history and
tools. It keeps working when nobody has the page open, and it picks up where it left off after a restart.

One Rust binary serves both the HTTP API and the web app. It stores its data in SQLite by default, or in
Postgres.

## What an agent can do

- **Talk with you** in the web app, with streaming replies, tool calls you can expand, and questions it asks
  when it needs a decision.
- **Use a computer**: a Linux box of its own on Docker or [boat.dev](https://boat.dev), with a desktop you
  can watch and take over.
- **Start work by itself** on a cron schedule, when a webhook is called, or when something it watches
  changes.
- **Call tools** from MCP servers ("connectors") without ever seeing their credentials.
- **Start sub-agents** for jobs that would block it, and get their results back in its conversation.
- **Message the other agents** in its space.

Agents run on [pi](https://github.com/earendil-works/pi), an open-source coding agent. Tuttofare runs one
pi process per agent, downloads a pinned and checksummed pi release on first start, and gives each process
a clean environment.

## Where to go next

- [Quick start](/docs/quick-start): run it locally with Docker and make a first agent.
- [Docker](/docs/docker): the container image, Compose and persistent data.
- [Postgres](/docs/postgres): use Postgres instead of SQLite.
- [Coolify](/docs/coolify) and [Dokploy](/docs/dokploy): deploy on a self-hosted platform.
- [Tailscale](/docs/tailscale): keep it private to your tailnet and let agents reach your devices.
- [Configuration reference](/docs/configuration): every flag and environment variable.
- [Concepts](/docs/concepts): spaces, agents, computers, connectors and triggers.
