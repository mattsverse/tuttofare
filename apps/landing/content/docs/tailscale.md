---
title: Tailscale
description: "Run Tuttofare inside your tailnet: reachable over HTTPS at a ts.net name, and able to reach other tailnet devices by their MagicDNS names."
group: Deploy
order: 7
---

With a [Tailscale](https://tailscale.com) sidecar, Tuttofare becomes a device on your tailnet:

- **People reach it privately** at `https://tuttofare.<your-tailnet>.ts.net`, with a real certificate and no
  port open to the internet.
- **Agents reach your tailnet**: a model server on a GPU box, an internal MCP server, a dashboard to watch,
  by MagicDNS names such as `gpu-box.<your-tailnet>.ts.net`.
- **Webhooks can stay public**, if you want, through Funnel on a separate port that serves nothing else.

## How it fits together

Tuttofare and Postgres share the network of a `tailscale` container (`network_mode: service:tailscale`).
That container runs Tailscale with kernel networking and MagicDNS, so every program in the shared network
(the server, each agent's pi process, Postgres) sees the tailnet and resolves its names. Tuttofare and
Postgres listen on `127.0.0.1` only; Tailscale Serve terminates HTTPS on port 443 and forwards to
Tuttofare.

Kernel networking matters here. Tailscale's container image defaults to userspace networking, in which
other programs can only reach the tailnet through a SOCKS or HTTP proxy. Agents run with a cleared
environment, so they would never see proxy settings.

## 1. Prepare your tailnet

In the [admin console](https://login.tailscale.com/admin):

1. **DNS:** turn on **MagicDNS** and **HTTPS Certificates**. Note your tailnet's DNS name, such as
   `tail1234.ts.net`.
2. **Access controls:** add a tag for the server and grants for what it may reach (the policy file is
   HuJSON, so comments are fine):

   ```json
   {
     "tagOwners": {
       "tag:tuttofare": ["autogroup:admin"]
     },
     "grants": [
       // People in the tailnet can open Tuttofare.
       { "src": ["autogroup:member"], "dst": ["tag:tuttofare"], "ip": ["tcp:443"] },
       // Tuttofare (and its agents) can reach the GPU box's model server.
       { "src": ["tag:tuttofare"], "dst": ["tag:gpu"], "ip": ["tcp:8000"] }
     ]
   }
   ```

   Adapt the second grant to whatever agents should reach, and nothing more. Merge these into your policy
   rather than replacing it.
3. **Keys:** create an auth key that is **pre-approved**, **not ephemeral**, and tagged `tag:tuttofare`.
   Tagged devices do not expire, so the server stays connected. An OAuth client secret works too: Tailscale
   then registers an ephemeral device unless you append `?ephemeral=false` to the secret.

## 2. The Compose file

```text
tuttofare/
├── compose.yaml
├── .env
└── tailscale/
    └── serve.json
```

```yaml
# compose.yaml
services:
  tailscale:
    image: tailscale/tailscale:latest
    restart: unless-stopped
    environment:
      TS_AUTHKEY: ${TS_AUTHKEY:?set TS_AUTHKEY}
      # Required with an OAuth client secret. With a tagged auth key it is optional, but must name the
      # key's tags exactly (or tags they own).
      TS_EXTRA_ARGS: --advertise-tags=tag:tuttofare
      TS_HOSTNAME: tuttofare
      TS_STATE_DIR: /var/lib/tailscale
      TS_AUTH_ONCE: "true"
      # Kernel networking, so every program in this network reaches the tailnet without a proxy.
      TS_USERSPACE: "false"
      # MagicDNS for everything sharing this network, Tuttofare and its agents included.
      TS_ACCEPT_DNS: "true"
      TS_SERVE_CONFIG: /config/serve.json
      TS_ENABLE_HEALTH_CHECK: "true"
      TS_LOCAL_ADDR_PORT: 127.0.0.1:9002
    volumes:
      - tailscale-state:/var/lib/tailscale
      # A directory, not the file itself, so Tailscale notices when serve.json changes.
      - ./tailscale:/config
    devices:
      - /dev/net/tun:/dev/net/tun
    cap_add:
      - net_admin
    healthcheck:
      test: ["CMD", "wget", "-q", "--spider", "http://127.0.0.1:9002/healthz"]
      interval: 10s
      timeout: 5s
      retries: 6

  tuttofare:
    image: ghcr.io/mattsverse/tuttofare:latest
    restart: unless-stopped
    network_mode: service:tailscale
    environment:
      TUTTOFARE_ORIGIN: ${TUTTOFARE_ORIGIN:?set TUTTOFARE_ORIGIN}
      # Only Tailscale Serve, in the same network, talks to the server.
      TUTTOFARE_LISTEN: 127.0.0.1:8080
      TUTTOFARE_DATABASE_URL: postgres://tuttofare:${POSTGRES_PASSWORD:?set POSTGRES_PASSWORD}@127.0.0.1:5432/tuttofare
    volumes:
      - tuttofare-data:/data
    depends_on:
      tailscale:
        condition: service_healthy
        # The shared network goes away when the tailscale container restarts; follow it.
        restart: true
      postgres:
        condition: service_healthy
    healthcheck:
      test:
        - CMD
        - bash
        - -c
        - >-
          exec 3<>/dev/tcp/127.0.0.1/8080 &&
          printf 'GET /api/v1/health HTTP/1.0\r\nHost: localhost\r\n\r\n' >&3 &&
          grep -q '"status":"ok"' <&3
      interval: 30s
      timeout: 5s
      start_period: 30s
      retries: 3

  postgres:
    image: postgres:18
    restart: unless-stopped
    network_mode: service:tailscale
    # Local connections only: the tailnet cannot reach the database.
    command: ["postgres", "-c", "listen_addresses=127.0.0.1"]
    environment:
      POSTGRES_USER: tuttofare
      POSTGRES_PASSWORD: ${POSTGRES_PASSWORD}
      POSTGRES_DB: tuttofare
    volumes:
      - postgres-data:/var/lib/postgresql
    depends_on:
      tailscale:
        condition: service_healthy
        restart: true
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -h 127.0.0.1 -U tuttofare -d tuttofare"]
      interval: 5s
      timeout: 5s
      retries: 10

volumes:
  tailscale-state:
  tuttofare-data:
  postgres-data:
```

`tailscale/serve.json`:

```json
{
  "TCP": {
    "443": { "HTTPS": true }
  },
  "Web": {
    "${TS_CERT_DOMAIN}:443": {
      "Handlers": { "/": { "Proxy": "http://127.0.0.1:8080" } }
    }
  }
}
```

Tailscale fills in `${TS_CERT_DOMAIN}` with the device's name, such as `tuttofare.tail1234.ts.net`.

```ini
# .env
TS_AUTHKEY=tskey-auth-…
TUTTOFARE_ORIGIN=https://tuttofare.tail1234.ts.net
POSTGRES_PASSWORD=
```

Fill in `POSTGRES_PASSWORD` with `openssl rand -hex 24`, and put your tailnet's name in
`TUTTOFARE_ORIGIN`. It must match the address people open exactly; Tuttofare refuses changes sent from any
other origin.

> [!NOTE]
> There is no `ports:` anywhere, so nothing is published on the host: Tuttofare is only reachable through
> the tailnet. Services that share another's network cannot publish ports of their own.

## 3. Start it

```sh
docker compose up -d
docker compose ps                              # all three become "healthy"
docker compose logs tuttofare | grep setup     # the link for the first account
```

Open `https://tuttofare.tail1234.ts.net` from any device on your tailnet. The first request can take a few
seconds while Tailscale gets the certificate.

## Reaching tailnet devices

Everything in the shared network resolves MagicDNS names, so use them wherever Tuttofare asks for a URL:

- **A model server** as an [OpenAI-compatible endpoint](/docs/providers): base URL
  `http://gpu-box.tail1234.ts.net:8000/v1`.
- **An internal MCP server** as a [connector](/docs/connectors):
  `http://tools.tail1234.ts.net:3000/mcp`.
- **A watch** on an internal page or API: `url` set to `http://grafana.tail1234.ts.net/api/health`.
- **Agents themselves**: pi's shell tools run in the same network, so `curl http://nas.tail1234.ts.net`
  works from an agent's working directory.

Check name resolution and access from inside the Tuttofare container:

```sh
docker compose exec tuttofare getent hosts gpu-box.tail1234.ts.net
docker compose exec tuttofare bash -c 'exec 3<>/dev/tcp/gpu-box.tail1234.ts.net/8000 && echo reachable'
```

If the name does not resolve, check that MagicDNS is on and `TS_ACCEPT_DNS` is `"true"`. If it resolves but
the connection hangs, a grant is missing: the tailnet policy blocks the traffic.

Prefer the full name (`gpu-box.tail1234.ts.net`) over the short one: it does not depend on DNS search
domains.

> [!WARNING]
> Agents' **computers** are separate machines (Docker containers or boat.dev VMs) and are not on the
> tailnet. Commands an agent runs with `computer_run` cannot reach tailnet names; its pi tools and
> Tuttofare's own requests can.

## Public webhooks with Funnel

Webhook senders such as CI or monitoring services are usually outside your tailnet. Funnel can publish
only the webhook path, on port 8443, while everything else stays private on 443. Replace
`tailscale/serve.json` with:

```json
{
  "TCP": {
    "443": { "HTTPS": true },
    "8443": { "HTTPS": true }
  },
  "Web": {
    "${TS_CERT_DOMAIN}:443": {
      "Handlers": { "/": { "Proxy": "http://127.0.0.1:8080" } }
    },
    "${TS_CERT_DOMAIN}:8443": {
      "Handlers": { "/api/v1/hooks/": { "Proxy": "http://127.0.0.1:8080/api/v1/hooks" } }
    }
  },
  "AllowFunnel": {
    "${TS_CERT_DOMAIN}:8443": true
  }
}
```

Tailscale removes the `/api/v1/hooks` prefix before proxying and appends the rest to the target URL, so
`/api/v1/hooks/<token>` reaches the same path on Tuttofare. Any other path on 8443 answers 404.

Funnel needs the `funnel` attribute for this device in your policy:

```json
"nodeAttrs": [
  { "target": ["tag:tuttofare"], "attr": ["funnel"] }
]
```

Tuttofare shows webhook URLs with its origin (port 443, tailnet only). Give senders outside the tailnet the
same URL with `:8443` after the host: `https://tuttofare.tail1234.ts.net:8443/api/v1/hooks/<token>`. Public
DNS for a Funnel name can take up to 10 minutes to appear, and Funnel traffic has bandwidth limits.

## Good to know

- **Keep `tailscale-state`.** It holds the device's identity; without it every restart registers a new
  device.
- **Sign-ins that redirect back** (connector OAuth, boat.dev) come back to your ts.net origin, so they only
  complete in a browser on the tailnet, which is where you are anyway.
- **Upgrades:** pin both images (`tailscale/tailscale:v1.x.y`, `ghcr.io/mattsverse/tuttofare:X.Y.Z`) and bump
  them deliberately. A new `tailscale` container restarts the other two, because they share its network.
- **SQLite instead of Postgres:** delete the `postgres` service, its volume, its `depends_on` entry,
  `TUTTOFARE_DATABASE_URL` and `POSTGRES_PASSWORD`.
- **Health:** `docker compose ps` shows all three services' health. Tailscale's `/healthz` turns healthy
  once the device has a tailnet address; see [Health checks](/docs/health-checks) for Tuttofare's own.
