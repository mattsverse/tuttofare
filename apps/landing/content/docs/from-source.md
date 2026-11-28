---
title: Build from source
description: "Build the single binary yourself, run it as a service, or set up a development checkout."
group: Deploy
order: 3
---

## Requirements

- Rust (stable) and [bun](https://bun.sh).
- Optionally [mise](https://mise.jdx.dev), which installs the exact tools the repository uses from
  `mise.toml`: Rust, bun, just, lefthook, cocogitto and watchexec.

```sh
git clone https://github.com/mattsverse/tuttofare.git
cd tuttofare
mise install      # or install Rust, bun and just yourself
just setup        # bun install
```

## Build the binary

```sh
just build
```

This builds the web app, then `target/release/tuttofare` with the web app embedded. Copy that one file
wherever you like.

```sh
./target/release/tuttofare serve \
  --origin https://agents.example.com \
  --listen 127.0.0.1:8080 \
  --data-dir /var/lib/tuttofare
```

With no `--database-url`, it uses `sqlite://data/tuttofare.db`, relative to the working directory. Set it
explicitly in production, for example `sqlite:///var/lib/tuttofare/tuttofare.db`.

On first start the server downloads the pinned pi release into `<runtime-dir>` (default `data/runtimes`) and
checks its SHA-256. To install it ahead of time, for example on a machine without internet access later:

```sh
tuttofare install-pi --runtime-dir /var/lib/tuttofare/runtimes
```

pi's tools expect `bash`, `git` and `ripgrep` on the `PATH`.

## Commands

| Command | What it does |
| --- | --- |
| `tuttofare serve` | Runs migrations, then serves the API and the web app. |
| `tuttofare migrate` | Applies pending migrations and exits. |
| `tuttofare install-pi` | Downloads and verifies the pinned pi release, then prints its path. |
| `tuttofare openapi` | Writes the OpenAPI document (to stdout, or `--output <file>`). |

Every flag of `serve` also reads an environment variable: see the
[configuration reference](/docs/configuration).

## Run it with systemd

```ini
# /etc/systemd/system/tuttofare.service
[Unit]
Description=Tuttofare
After=network-online.target
Wants=network-online.target

[Service]
User=tuttofare
WorkingDirectory=/var/lib/tuttofare
Environment=TUTTOFARE_ORIGIN=https://agents.example.com
Environment=TUTTOFARE_LISTEN=127.0.0.1:8080
Environment=TUTTOFARE_DATA_DIR=/var/lib/tuttofare
Environment=TUTTOFARE_RUNTIME_DIR=/var/lib/tuttofare/runtimes
Environment=TUTTOFARE_DATABASE_URL=sqlite:///var/lib/tuttofare/tuttofare.db
ExecStart=/usr/local/bin/tuttofare serve
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

```sh
sudo systemctl enable --now tuttofare
journalctl -u tuttofare | grep setup
```

On `SIGTERM` the server stops its agents without changing whether they should run, so they resume on the
next start.

## Development

```sh
just dev
```

This runs the API on `127.0.0.1:8787` (restarted on change when watchexec is installed) and the web app on
`http://127.0.0.1:8888`, which proxies `/api`. Copy `.env.example` to `.env.local` for local settings;
`just dev` loads it. `just check` runs everything CI runs.
