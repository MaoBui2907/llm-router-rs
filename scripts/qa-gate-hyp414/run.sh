#!/usr/bin/env bash
# Boot the mock Verathos upstream and the router binary under test (HYP-414 gate).
# Local fixture credentials only; never a real secret.
set -u
ROOT="$(cd "$(dirname "$0")" && pwd)"
BIN="${BIN:-$ROOT/../../target/release/llm-router}"   # cargo build --release at the repo root
export MOCK_PORT=9400
export MOCK_OUT="$ROOT/out"

mkdir -p "$ROOT/data" "$ROOT/out"
rm -f "$ROOT/data/router.db" "$ROOT/data/router.db-wal" "$ROOT/data/router.db-shm"

pkill -f "mock-verathos.mjs" 2>/dev/null
pkill -f "release/llm-router" 2>/dev/null
sleep 1

timeout 7200 node "$ROOT/mock-verathos.mjs" > "$ROOT/out/mock.log" 2>&1 &
echo "mock pid $!"
sleep 1

ROUTER_MASTER_KEY='MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=' \
ROUTER_DB_PATH="$ROOT/data/router.db" \
ROUTER_BIND='0.0.0.0:8089' \
ROUTER_BOOTSTRAP_ADMIN_EMAIL='qa-owner@example.test' \
ROUTER_BOOTSTRAP_ADMIN_PASSWORD='qa-fixture-password-123' \
ROUTER_ALLOW_INSECURE_UPSTREAM='1' \
ROUTER_COOKIE_SECURE='0' \
LOG_FORMAT='json' \
RUST_LOG='info' \
timeout 7200 "$BIN" > "$ROOT/out/router.log" 2>&1 &
echo "router pid $!"
sleep 3
curl -fsS -m 4 http://127.0.0.1:8089/healthz; echo
curl -fsS -m 4 http://127.0.0.1:8089/readyz; echo
curl -fsS -m 4 http://127.0.0.1:9400/_state; echo
