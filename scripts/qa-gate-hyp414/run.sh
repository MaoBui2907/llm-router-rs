#!/usr/bin/env bash
# Boot the mock Verathos upstream and the router binary under test (HYP-414 gate).
# Local fixture credentials only; never a real secret.
set -u
ROOT="$(cd "$(dirname "$0")" && pwd)"
BIN="${BIN:-$ROOT/../../target/release/llm-router}"   # cargo build --release at the repo root; override with BIN= to test another head
export MOCK_PORT=9400
export MOCK_OUT="$ROOT/out"

mkdir -p "$ROOT/data" "$ROOT/out"
rm -f "$ROOT/data/router.db" "$ROOT/data/router.db-wal" "$ROOT/data/router.db-shm"

# Stop only the processes a previous run of this script started, by pidfile. A
# `pkill -f <pattern>` here also matches any shell or editor whose command line
# merely contains the pattern (this script's own path, a `BIN=` argument), so it
# can kill the caller. Pids are recorded on start instead.
stop_pidfile() { # $1=pidfile
  [ -f "$1" ] || return 0
  local pid; pid=$(cat "$1" 2>/dev/null)
  case "$pid" in ''|*[!0-9]*) rm -f "$1"; return 0;; esac
  if kill -0 "$pid" 2>/dev/null; then
    kill "$pid" 2>/dev/null
    for _ in $(seq 1 20); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
    kill -9 "$pid" 2>/dev/null
  fi
  rm -f "$1"
}
stop_pidfile "$ROOT/out/router.pid"
stop_pidfile "$ROOT/out/mock.pid"
sleep 1

timeout 7200 node "$ROOT/mock-verathos.mjs" > "$ROOT/out/mock.log" 2>&1 &
echo $! > "$ROOT/out/mock.pid"
echo "mock pid $(cat "$ROOT/out/mock.pid")"
sleep 1
# The mock must serve the pinned catalogue: seed.sh derives price_in from it, and a
# missing/failed mock would otherwise only show up as a later, confusing failure.
# Ready check with a retry window: on a loaded runner node needs more than the
# one second above before it accepts, and a single refused curl aborted the run.
READY=0
for _ in $(seq 1 40); do
  if curl -fsS -m 2 http://127.0.0.1:9400/v1/models -o /dev/null; then READY=1; break; fi
  sleep 0.25
done
if [ "$READY" != 1 ]; then
  echo "FATAL: mock upstream did not serve GET /v1/models — see $ROOT/out/mock.log" >&2
  tail -n 20 "$ROOT/out/mock.log" >&2
  exit 1
fi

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
echo $! > "$ROOT/out/router.pid"
echo "router pid $(cat "$ROOT/out/router.pid")"
sleep 3
curl -fsS -m 4 http://127.0.0.1:8089/healthz; echo
curl -fsS -m 4 http://127.0.0.1:8089/readyz; echo
curl -fsS -m 4 http://127.0.0.1:9400/_state; echo
