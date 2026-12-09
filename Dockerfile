# syntax=docker/dockerfile:1
#
# Multi-stage build: the builder compiles a static-ish release binary, the
# runtime stage ships only that binary plus curl (for HEALTHCHECK) and tini (for
# signal handling / reaping). No toolchain, no cargo registry, no source in the
# final image.
#
#   docker build -t llm-router .
#   docker run --rm -p 8080:8080 -v router-data:/data \
#     -e ROUTER_MASTER_KEY=... -e ROUTER_DB_PATH=/data/router.db llm-router

FROM rust:1.83-slim AS builder
WORKDIR /build

# curl + ca-certificates for any build-time tooling; libssl is not needed
# because reqwest uses rustls.
RUN apt-get update \
    && apt-get install -y --no-install-recommends pkg-config \
    && rm -rf /var/lib/apt/lists/*

# Dependency layer: a stub main/lib builds the whole dependency tree once, so
# editing source does not re-download or re-compile dependencies. `--locked`
# enforces that the committed Cargo.lock is what actually builds.
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src \
    && echo 'fn main() {}' > src/main.rs \
    && echo '' > src/lib.rs \
    && cargo build --release --locked \
    && rm -rf src

COPY src ./src
# `src/static/**` — including the vendored Bootstrap/htmx dist — is compiled in by
# `include_str!`/`include_bytes!` in `src/admin/mod.rs`, so the assets travel in
# this COPY and the runtime image needs no static directory and no node build.
COPY migrations ./migrations
# `sqlx::migrate!` reads migrations/ at compile time **and** `askama.toml` tells
# askama where the templates live. Both are compile-time inputs, so both have to
# be in the build context: without `askama.toml` askama falls back to
# `./templates` and the build dies with `template "models/list.html" not found`
# (CI job `docker compose up`).
COPY askama.toml ./
# Touching a source file guarantees the real build does not reuse the stub
# artifacts built for the dependency layer above.
RUN touch src/main.rs src/lib.rs \
    && cargo build --release --locked

FROM debian:bookworm-slim AS runtime

# curl: used by HEALTHCHECK. tini: PID 1 that forwards SIGTERM to the router so
# graceful shutdown (drain + pool close) actually runs in the container.
# sqlite3: the documented backup/rollback path in README (`VACUUM INTO`) runs
# `docker compose exec router sqlite3 ...`, so the CLI has to exist in the image.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl tini sqlite3 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 router \
    && useradd --uid 10001 --gid router --no-create-home --shell /usr/sbin/nologin router \
    && mkdir -p /data \
    && chown router:router /data

COPY --from=builder /build/target/release/llm-router /usr/local/bin/llm-router

# Unprivileged: the process needs /data (the SQLite volume) and nothing else.
USER 10001:10001
ENV ROUTER_DB_PATH=/data/router.db \
    ROUTER_BIND=0.0.0.0:8080 \
    LOG_FORMAT=json \
    RUST_LOG=info
VOLUME ["/data"]
EXPOSE 8080

# Liveness only: /healthz never touches the database, so a slow disk cannot make
# Docker restart a healthy process (readiness is /readyz, polled by operators).
# Shell form: the port is derived from ROUTER_BIND at runtime, which needs shell
# parameter expansion (the exec form would pass `${ROUTER_BIND##*:}` literally).
HEALTHCHECK --interval=15s --timeout=3s --start-period=5s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${ROUTER_BIND##*:}/healthz" || exit 1

ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["/usr/local/bin/llm-router"]
