---
title: Connectors
description: "Give agents tools from MCP servers, with credentials that stay on the server."
group: Use
order: 4
---

A connector is a remote MCP server (streamable HTTP). An owner adds it once for the space in **Settings →
Connectors**; members switch it on per agent from the agent's panel.

## Agents never see credentials

At each start, an agent is given one entry per connector it uses, pointing at
`/api/v1/mcp/{id}` on Tuttofare with a token that lasts as long as that process. Tuttofare forwards each
request to the real server with the connector's credentials and streams the answer back. A prompt injection
in the agent has no API key or OAuth token to leak.

## Authentication

- **None**, for open servers.
- **Headers**: fixed headers such as `Authorization: Bearer …` or `X-API-Key`. They are stored encrypted, and
  only their names are shown afterwards.
- **OAuth**: **Sign in** follows the MCP authorization spec, with PKCE. Tuttofare uses a client you registered
  by hand, its own client metadata document (on `https://` origins), or dynamic client registration. Tokens
  are refreshed before they expire, so running agents need no restart. When a refresh is refused, the
  connector asks an owner to sign in again.

For a client registered by hand, use the redirect URL `<origin>/api/v1/connectors/oauth/callback`.

## Exposure

How the tools appear to the agent, from pi: `codemode` (default), `deferred` or `direct`. Tools are named
`mcp__<id>__<tool>`.

## The catalog

Owners can install common connectors from a shared catalog, the
[`tuttofare-connectors`](https://github.com/mattsverse/tuttofare-connectors) repository, where anyone can
add an entry by pull request. An entry says where the server is, how it authenticates and what the owner
fills in; installing it creates an ordinary connector you can edit afterwards.

Set `TUTTOFARE_CONNECTOR_CATALOG` to use another catalog, or to an empty value to turn it off.

## Good to know

- **Check connection** lists the server's tools.
- Editing a connector, finishing a sign-in or changing an agent's connectors restarts the agents concerned.
- The server makes these requests itself, so a connector can reach whatever the server can reach.
