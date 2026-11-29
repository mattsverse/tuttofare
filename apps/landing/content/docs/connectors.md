---
title: Connectors
description: "Give agents tools from MCP servers, with credentials that stay on the server."
group: Use
order: 5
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

## Agents adding connectors

When a task needs a service it has no tools for, an agent can find and add a connector itself, and a person
approves each step in the chat:

1. `search_connectors` looks through the space's connectors first, then the catalog.
2. `use_connector` switches on one of the space's connectors for the agent. Any member can approve it.
3. `add_connector` adds a catalog entry, or a server described by hand (its URL, a name and how it
   authenticates), to the space and switches it on for the agent. Only an owner can approve it, as on the
   Connectors page.

The agent never handles credentials. It proposes the connector without them, and the approval card asks the
person for the API key, the header values or other secret inputs. If the connector uses OAuth, a **Sign in**
card follows, and the agent waits until an owner has signed in or picked **Skip**. The new tools arrive once
the agent's current turn ends. Sub-agents cannot add connectors.

## Good to know

- **Check connection** lists the server's tools.
- Editing a connector, finishing a sign-in or changing an agent's connectors doesn't restart anything. The
  agents concerned reconnect once their current work is done.
- The server makes these requests itself, so a connector can reach whatever the server can reach.
