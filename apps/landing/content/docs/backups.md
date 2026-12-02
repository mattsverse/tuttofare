---
title: Backups and upgrades
description: "What to back up, how to restore, and what happens when you upgrade."
group: Deploy
order: 10
---

## What to back up

1. **The database**: the SQLite file or your Postgres database.
2. **The data directory**: agents' working directories, conversation history and memories
   (`agents/<id>/memories.db`, SQLite files in WAL mode, even with Postgres).
3. **The secret key**: `secret.key` in the data directory, or wherever you keep `TUTTOFARE_SECRET_KEY`.
   Without it, every secret, connector credential and secret manager credential is unreadable.

Agents' computers are separate: Docker computers keep `/root` in a volume named
`tuttofare-computer-<id>-home`; boat.dev keeps a stopped sandbox's disk as a snapshot.

## SQLite

The database runs in WAL mode, so copying the file while the server writes can catch it half-way. Either
stop the server first, or take an online copy with the `sqlite3` tool:

```sh
sqlite3 /data/tuttofare.db ".backup '/backups/tuttofare.db'"
```

With Docker, a simple full backup of the volume:

```sh
docker stop tuttofare
docker run --rm -v tuttofare:/data -v "$PWD":/backup debian:bookworm-slim \
  tar czf /backup/tuttofare-$(date +%F).tar.gz -C /data .
docker start tuttofare
```

## Postgres

Back up the database with your usual tools, and the data directory beside it:

```sh
docker compose exec postgres pg_dump -U tuttofare -Fc tuttofare > tuttofare-$(date +%F).dump
```

## Upgrading

Pull the new image (or build the new binary) and restart:

```sh
docker compose pull
docker compose up -d
```

On start the server applies new migrations, then resumes every agent that was running. Conversations
continue from their history. Back up before upgrading across several releases, since migrations only go
forward.

The changelog lists what changed in each release; it is generated from the commit history.
