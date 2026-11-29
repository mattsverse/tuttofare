---
title: Spaces and people
description: "Share agents with other people, who can do what, and how invites work."
group: Use
order: 8
---

A space owns agents, connectors, secrets, model providers and computer settings. The first account gets a
space called **Personal**; anyone can make more from the space menu at the top of the sidebar.

## Roles

| | Member | Owner |
| --- | --- | --- |
| Make, run and talk to the space's agents | ✓ | ✓ |
| Switch connectors on for an agent | ✓ | ✓ |
| Write skills and switch them on for an agent | ✓ | ✓ |
| Add connectors and sign them in | | ✓ |
| Manage secrets and model providers | | ✓ |
| Choose and connect computer providers | | ✓ |
| Invite people, change roles, remove members | | ✓ |

A space always keeps at least one owner.

## Isolation

A space you do not belong to answers 404, along with everything in it. Agents only see and message agents of
their own space, and only use its connectors and secrets.

## Invites

Owners make invite links in **Settings → Members**, with a role. A link works once and lasts 7 days; only
its SHA-256 is stored. Someone already signed in joins the space; anyone else signs up with the link.

## Accounts and sessions

- Passwords are hashed with Argon2id.
- Sessions are server-side: the database keeps only a hash of each token. **Settings → Sessions** lists
  them and signs others out.
- Deleting a space needs its agents deleted first, so their processes and computers go with them.
