---
title: HTTPS and reverse proxies
description: "Put Tuttofare behind Caddy or nginx with TLS, and what the proxy has to pass through."
group: Deploy
order: 6
---

Tuttofare speaks plain HTTP. In production, run it behind a proxy that terminates TLS, and set the origin to
the public `https://` URL:

```sh
TUTTOFARE_ORIGIN=https://agents.example.com
TUTTOFARE_LISTEN=127.0.0.1:8080
```

With an `https://` origin the session cookie is `__Host-tuttofare_session`, marked `Secure`, `HttpOnly`
and `SameSite=Lax`.

## What the proxy must allow

- **The `Origin` header, unchanged.** The server refuses writes whose `Origin` is not `TUTTOFARE_ORIGIN`.
  Proxies pass it by default; do not rewrite it.
- **Server-sent events.** Conversations and the agent list stream over long-lived `text/event-stream`
  responses (`/api/v1/agents/{id}/events`, `/api/v1/spaces/{id}/agents/events`). Turn off response
  buffering and allow long read timeouts. A conversation that cannot stream falls back to long-polling,
  which works but is slower.
- **WebSockets.** A Docker computer's screen is a WebSocket at `/api/v1/agents/{id}/computer/screen`.
- **Request bodies of at least 64 KiB**, the most a webhook accepts.

## Caddy

Caddy gets a certificate, passes WebSockets and flushes event streams on its own:

```caddy
agents.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

## nginx

```nginx
server {
    listen 443 ssl;
    http2 on;
    server_name agents.example.com;

    ssl_certificate     /etc/letsencrypt/live/agents.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/agents.example.com/privkey.pem;

    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;

        # Computer screens (WebSocket).
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $connection_upgrade;

        # Conversations stream as server-sent events.
        proxy_buffering off;
        proxy_read_timeout 1h;
    }
}

map $http_upgrade $connection_upgrade {
    default upgrade;
    ''      close;
}
```

## Sign-ins that redirect back

Connector OAuth and boat.dev sign-ins redirect the browser to callbacks under your origin:

- `<origin>/api/v1/connectors/oauth/callback`
- `<origin>/api/v1/computer-providers/oauth/callback`

They only work when `TUTTOFARE_ORIGIN` is the address people actually use. Tuttofare's own client metadata
document for MCP servers (`/api/v1/connectors/oauth/client.json`) is only offered on `https://` origins.
