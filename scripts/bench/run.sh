#!/usr/bin/env bash
# Boot the HYP-414 harness with a paced SSE mock, seed it, and run the latency
# probe (HYP-442). Reuses scripts/qa-gate-hyp414/{run.sh,seed.sh} instead of a
# second harness; the only addition is SSE pacing on the mock.
#
# BIN=target/release/llm-router by default (cargo build --release).
# Usage: scripts/bench/run.sh [extra args passed to latency-probe.mjs]
set -u
ROOT="$(cd "$(dirname "$0")" && pwd)"
QA="$ROOT/../qa-gate-hyp414"
BIN="${BIN:-$ROOT/../../target/release/llm-router}"
R="http://127.0.0.1:8089"
JAR="$QA/out/seed-cookies.txt"
mkdir -p "$QA/out" "$ROOT/out"
CSRF() { grep -o 'name="_csrf" value="[^"]*"' "$1" | head -1 | sed 's/.*value="//;s/"//'; }

boot_env() { # $1=bind $2=db
  ROUTER_MASTER_KEY='MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=' \
  ROUTER_DB_PATH="$2" ROUTER_BIND="$1" \
  ROUTER_BOOTSTRAP_ADMIN_EMAIL='qa-owner@example.test' \
  ROUTER_BOOTSTRAP_ADMIN_PASSWORD='qa-fixture-password-123' \
  ROUTER_ALLOW_INSECURE_UPSTREAM='1' ROUTER_COOKIE_SECURE='0' LOG_FORMAT='json' RUST_LOG='info' \
  "$BIN"
}

# --- cold start: fresh DB, empty listen, time until /readyz answers -----------
rm -f "$ROOT/out/startup.db"*
T0=$(date +%s%3N)
boot_env '127.0.0.1:8090' "$ROOT/out/startup.db" > "$ROOT/out/startup.log" 2>&1 &
SPID=$!
for _ in $(seq 1 300); do
  curl -fsS -m 1 http://127.0.0.1:8090/readyz -o /dev/null && break
  sleep 0.05
done
echo $(( $(date +%s%3N) - T0 )) > "$ROOT/out/startup-ms.txt"
kill "$SPID" 2>/dev/null
wait "$SPID" 2>/dev/null
echo "cold start to /readyz: $(cat "$ROOT/out/startup-ms.txt") ms"

# --- harness: paced mock + router + seed -------------------------------------
# 250 ms to first token, 20 ms/token, 40 tokens ⇒ ~1 s stream: slow enough that
# router overhead moves the total by more than the noise between runs.
export MOCK_SSE="${MOCK_SSE:-1}" MOCK_TTFT_MS="${MOCK_TTFT_MS:-250}" \
       MOCK_TOKEN_MS="${MOCK_TOKEN_MS:-20}" MOCK_TOKENS="${MOCK_TOKENS:-40}"
bash "$QA/run.sh" || exit 1
bash "$QA/seed.sh" || exit 1

# One client key, through the same admin form the UI posts. The plaintext exists
# only in that one response, so it is read out of /keys/reveal and never logged.
curl -sS -m 10 -b "$JAR" "$R/keys/new" -o "$QA/out/bench-key-new.html"
T=$(CSRF "$QA/out/bench-key-new.html")
LOC=$(curl -sS -m 10 -b "$JAR" -X POST "$R/keys" --data-urlencode "_csrf=$T" \
  --data-urlencode "label=bench-probe" --data-urlencode "quota_period=month" \
  --data-urlencode "quota_limit=" --data-urlencode "warn_ratio_pct=80" \
  --data-urlencode "rpm_limit=" --data-urlencode "expires_at=" \
  -o /dev/null -D - | grep -io 'location: [^[:space:]]*' | sed 's/.*location: //I' | tr -d '\r')
[ -n "$LOC" ] || { echo "FATAL: client key not created (no redirect)" >&2; exit 1; }
# The plaintext sits on its own line inside the readonly input, so match the
# `value="..." readonly` tail rather than the (multi-line) input tag.
KEY=$(curl -sS -m 10 -b "$JAR" "${R}${LOC}" \
  | grep -o 'value="[^"]*" readonly' | head -1 | sed 's/value="//;s/" readonly//')
[ -n "$KEY" ] || { echo "FATAL: key plaintext not found on reveal page" >&2; exit 1; }
echo "client key: created (plaintext not logged)"

node "$ROOT/latency-probe.mjs" --key "$KEY" --router-pid "$(cat "$QA/out/router.pid")" \
  --out "$ROOT/out" "$@"

# Rows the probe actually wrote: one `usage_log` row per proxied request, and the
# WAL size that grew for them. Code-derived claim, checked here instead of trusted.
DB="$QA/data/router.db"
if command -v sqlite3 >/dev/null; then
  echo "usage_log rows: $(sqlite3 "$DB" 'select count(*) from usage_log')"
  echo "db size: $(du -h "$DB" | cut -f1) (wal $(du -h "$DB-wal" 2>/dev/null | cut -f1))"
fi
