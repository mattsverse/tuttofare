set shell := ["bash", "-eu", "-o", "pipefail", "-c"]

default:
    @just --list

# Install dependencies and git hooks.
setup:
    bun install --frozen-lockfile
    lefthook install || echo "lefthook: run 'git init' first, then 'lefthook install'"

# Rust API on :8787 (restarts on change) and Vite on :8888 (proxies /api). Open TUTTOFARE_ORIGIN (default http://127.0.0.1:8888).
dev:
    #!/usr/bin/env bash
    # Bash 3.2 compatible (macOS): the server runs in the background, Vite in the foreground.
    set -euo pipefail
    if [ -f .env.local ]; then set -a; source .env.local; set +a; fi
    if command -v watchexec >/dev/null; then
        watchexec --restart --watch apps/server --exts rs,sql,toml -- cargo run -p tuttofare-server -- serve &
    else
        echo "tip: install watchexec to restart the server on change"
        cargo run -p tuttofare-server -- serve &
    fi
    server=$!
    trap 'kill $server 2>/dev/null || true; wait $server 2>/dev/null || true' EXIT
    cd apps/web && bun run dev

# The marketing site and docs (apps/landing) on http://127.0.0.1:8899.
landing:
    cd apps/landing && bun run dev

# Prerender the site to apps/landing/dist/client, static files for any host.
build-landing:
    cd apps/landing && bun run build

# Build and deploy the site to tuttofare.dev from this checkout (wrangler login or CLOUDFLARE_API_TOKEN).
# CI does this for each release (.github/workflows/landing.yml).
deploy-landing: build-landing
    cd apps/landing && bunx wrangler deploy

# Serve the built site the way Cloudflare does (trailing slashes, 404 page) on http://127.0.0.1:8798.
preview-landing: build-landing
    cd apps/landing && bunx wrangler dev --port 8798

# Postgres for local development (TUTTOFARE_POSTGRES_PORT picks the host port): `just dev-postgres` then
# TUTTOFARE_DATABASE_URL=postgres://tuttofare:tuttofare@127.0.0.1:5432/tuttofare just dev
dev-postgres:
    docker compose up -d postgres

# Regenerate the OpenAPI document and the @tuttofare/api client after changing a route.
api:
    cargo run -q -p tuttofare-server -- openapi --output packages/api/src/generated/openapi.json
    cd packages/api && bun run generate

# Fail if the committed client is out of date with the server.
api-check:
    #!/usr/bin/env bash
    set -euo pipefail
    out=$(mktemp -d)
    trap 'rm -rf "$out"' EXIT
    cargo run -q -p tuttofare-server -- openapi --output "$out/openapi.json"
    (cd packages/api && bun run scripts/generate.ts "$out/openapi.json" "$out")
    diff -ru packages/api/src/generated "$out" || { echo "API client is stale: run 'just api'" >&2; exit 1; }

# Print the checksum table for a pi release, to paste into apps/server/src/runtime/install.rs.
pi-checksums version:
    curl -fsSL https://github.com/earendil-works/pi/releases/download/v{{version}}/SHA256SUMS \
        | awk '$2 ~ /^pi-(darwin|linux)-(arm64|x64)\.tar\.gz$/ { sub(/^pi-/, "", $2); sub(/\.tar\.gz$/, "", $2); printf "    (\"%s\", \"%s\"),\n", $2, $1 }'

test: test-rust test-web

# nextest runs every test binary in parallel (cargo test runs them one after another); it skips
# doctests, so those run separately.
test-rust:
    cargo nextest run --workspace --locked
    cargo test --workspace --locked --doc

test-web:
    # Headless Chromium for the web app's layout tests (`*.layout.test.ts`); skipped once downloaded.
    cd apps/web && bunx playwright-core install chromium
    cd packages/api && bun run test
    cd apps/web && bun run test
    cd apps/landing && bun run test

lint: lint-rust lint-web

lint-rust:
    cargo fmt --check
    cargo clippy --workspace --all-targets --locked -- -D warnings

lint-web:
    cd apps/web && bun run lint
    cd apps/web && bun run doctor
    cd apps/landing && bun run lint
    cd apps/landing && bun run doctor
    cd packages/api && bun run lint

fmt:
    cargo fmt

# Everything CI runs (CI splits it into two parallel jobs: .github/workflows/ci.yml).
check: lint api-check test build build-landing

# One self-contained binary at target/release/tuttofare with the web app embedded.
build:
    cd apps/web && bun run build
    cargo build --release -p tuttofare-server

# Make a migration for both databases, e.g. `just new-migration agents`.
new-migration name:
    #!/usr/bin/env bash
    set -euo pipefail
    [[ "{{name}}" =~ ^[a-z0-9_]+$ ]] || { echo "use lowercase letters, digits and _"; exit 1; }
    file="$(date -u +%Y%m%d%H%M%S)_{{name}}.sql"
    echo "-- SQLite" > "apps/server/migrations/sqlite/$file"
    echo "-- Postgres: the same change as sqlite/$file" > "apps/server/migrations/postgres/$file"
    echo "apps/server/migrations/sqlite/$file"
    echo "apps/server/migrations/postgres/$file"
