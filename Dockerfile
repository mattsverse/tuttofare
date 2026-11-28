# syntax=docker/dockerfile:1
FROM oven/bun:1 AS web
WORKDIR /src
COPY package.json bun.lock bunfig.toml ./
COPY apps/web/package.json apps/web/
COPY packages/api/package.json packages/api/
# Only what the embedded web app needs: apps/landing is the public site, deployed on its own.
RUN bun install --frozen-lockfile --filter web --filter @tuttofare/api
COPY apps/web apps/web
COPY packages/api packages/api
RUN cd apps/web && bun run build

FROM rust:1-bookworm AS server
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY apps/server apps/server
COPY --from=web /src/apps/web/dist apps/web/dist
RUN cargo build --release -p tuttofare-server \
    && ./target/release/tuttofare install-pi --runtime-dir /opt/tuttofare/runtimes

FROM debian:bookworm-slim
# bash, git and ripgrep are what pi's tools shell out to; tzdata resolves trigger time zones.
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates bash git ripgrep tzdata && rm -rf /var/lib/apt/lists/* \
    && useradd --system --home /data tuttofare && mkdir -p /data && chown tuttofare /data
COPY --from=server /src/target/release/tuttofare /usr/local/bin/tuttofare
COPY --from=server /opt/tuttofare/runtimes /opt/tuttofare/runtimes
USER tuttofare
WORKDIR /data
ENV TUTTOFARE_LISTEN=0.0.0.0:8080 \
    TUTTOFARE_RUNTIME_DIR=/opt/tuttofare/runtimes \
    TUTTOFARE_DATA_DIR=/data \
    TUTTOFARE_DATABASE_URL=sqlite:///data/tuttofare.db
EXPOSE 8080
VOLUME /data
ENTRYPOINT ["tuttofare"]
CMD ["serve"]
