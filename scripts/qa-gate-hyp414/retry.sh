#!/usr/bin/env bash
# HYP-414 gate — AC-6 retry matrix on the decision plane, plus /usage evidence.
set -u
ROOT="$(cd "$(dirname "$0")" && pwd)"; OUT="$ROOT/out"; R="http://127.0.0.1:8089"; M="http://127.0.0.1:9400"
JAR="$OUT/seed-cookies.txt"; KEY=$(cat "$OUT/client_key")
csrf() { grep -o 'name="_csrf" value="[^"]*"' "$1" | head -1 | sed 's/.*value="//;s/"//'; }
seqn() { curl -sS -m 5 "$M/_state" | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{try{console.log(JSON.parse(s).seq)}catch(e){console.log(-1)}})'; }
cooldowns() { sqlite3 -header -column "$ROOT/data/router.db" "select id,label,priority,cooldown_until,backoff_level,consecutive_failures,last_error_code from provider_key where provider_id=1 order by priority,id;"; }
dec() { curl -sS -m 20 -X POST "$R/v1/systemone" -H "authorization: Bearer $KEY" -H 'content-type: application/json' \
  --data-binary @"$OUT/request.json" -o "$1" -D "$2" -w "%{http_code}"; }

echo "=== AC-4: /usage page shows the decision row ==="
# usage_log is written by a buffered writer (50 ms flush), so a page fetched right
# after the last request can still show 0 rows. Poll with a bounded wait instead of
# reporting a race as a defect.
for i in $(seq 1 20); do
  curl -sS -m 10 -b "$JAR" "$R/usage" -o "$OUT/usage.html"
  [ "$(grep -c 'd3-mini' "$OUT/usage.html")" -gt 0 ] && break
  sleep 0.25
done
echo "usage_rows_with_d3_mini=$(grep -c 'd3-mini' "$OUT/usage.html")"
echo "usage_page_row_total=$(grep -oE '<strong>[0-9]+</strong> dòng' "$OUT/usage.html" | head -1)"
echo "usage_upstream_model_cells=$(grep -o '>d3-mini<' "$OUT/usage.html" | wc -l)  # Alias + Model upstream columns"
curl -sS -m 10 -b "$JAR" "$R/usage" -o "$OUT/usage-after.html"

echo
echo "=== AC-6a: broken 401 key at the top -> cooldown + next key ==="
curl -sS -m 10 -b "$JAR" "$R/providers/1" -o "$OUT/p1.html"; T=$(csrf "$OUT/p1.html")
curl -sS -m 10 -b "$JAR" -X POST "$R/providers/1/keys/2/move" --data-urlencode "_csrf=$T" --data-urlencode "delta=-1" -o /dev/null -D "$OUT/move.h"
echo "move up: $(grep -oE 'HTTP/[0-9.]+ [0-9]{3}' "$OUT/move.h")"
cooldowns
BEFORE=$(seqn); CODE=$(dec "$OUT/r401.body" "$OUT/r401.h")
AFTER=$(seqn)
echo "http=$CODE upstream_requests=$((AFTER-BEFORE))"
grep -iE '^(x-request-id|x-ratelimit-remaining-requests)' "$OUT/r401.h" | tr -d '\r'
cooldowns
sqlite3 "$ROOT/data/router.db" "select 'key2_cooldown_ms_ahead=' || (cooldown_until - cast(strftime('%s','now') as integer)*1000) from provider_key where id=2;"
echo "key2_last_error=$(sqlite3 "$ROOT/data/provider.db" "select 1" 2>/dev/null; sqlite3 "$ROOT/data/router.db" "select last_error_code from provider_key where id=2;")"

echo
echo "=== AC-6b: 429 with Retry-After: 7 at the top ==="
curl -sS -m 10 -b "$JAR" "$R/providers/1" -o "$OUT/p1.html"; T=$(csrf "$OUT/p1.html")
curl -sS -m 10 -b "$JAR" -X POST "$R/providers/1/keys/3/move" --data-urlencode "_csrf=$T" --data-urlencode "delta=-1" -o /dev/null
curl -sS -m 10 -b "$JAR" "$R/providers/1" -o "$OUT/p1.html"; T=$(csrf "$OUT/p1.html")
curl -sS -m 10 -b "$JAR" -X POST "$R/providers/1/keys/3/move" --data-urlencode "_csrf=$T" --data-urlencode "delta=-1" -o /dev/null
cooldowns
BEFORE=$(seqn); CODE=$(dec "$OUT/r429.body" "$OUT/r429.h"); AFTER=$(seqn)
echo "http=$CODE upstream_requests=$((AFTER-BEFORE))"
cooldowns
sqlite3 "$ROOT/data/router.db" "select 'key3_cooldown_ms_ahead=' || (cooldown_until - cast(strftime('%s','now') as integer)*1000) from provider_key where id=3;"

echo
echo "=== AC-6c: upstream dies after the first byte -> no retry ==="
# good key back on top (priority 0), broken/limited parked below
curl -sS -m 10 -b "$JAR" "$R/providers/1" -o "$OUT/p1.html"; T=$(csrf "$OUT/p1.html")
curl -sS -m 10 -b "$JAR" -X POST "$R/providers/1/keys/1/move" --data-urlencode "_csrf=$T" --data-urlencode "delta=-1" -o /dev/null
sqlite3 -header -column "$ROOT/data/router.db" "select id,label,priority from provider_key where provider_id=1 order by priority,id;"
curl -sS -m 5 -X POST "$M/_ctl" -H 'content-type: application/json' -d '{"mode":"cut"}' > /dev/null
BEFORE=$(seqn)
CODE=$(dec "$OUT/rcut.body" "$OUT/rcut.h" 2>"$OUT/rcut.err"); RC=$?
AFTER=$(seqn)
echo "http=$CODE curl_exit=$RC upstream_requests=$((AFTER-BEFORE))"
echo "body_len=$(wc -c < "$OUT/rcut.body")"
head -c 200 "$OUT/rcut.body"; echo
head -3 "$OUT/rcut.err"
curl -sS -m 5 -X POST "$M/_ctl" -H 'content-type: application/json' -d '{"mode":"ok"}' > /dev/null

echo
echo "=== usage rows after retry matrix ==="
sqlite3 -header -column "$ROOT/data/router.db" "select id,alias,status_code,outcome,prompt_tokens,cost_micro_usd,usage_source,error_code from usage_log order by id;"
