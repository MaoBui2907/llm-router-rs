#!/usr/bin/env bash
# HYP-414 AC-8 — upgrade path + the documented rollback (snapshot, not down-migration).
# Old binary = main@a2ca8f1 (4 migrations). New binary = head under test (5 migrations).
set -u
ROOT="$(cd "$(dirname "$0")" && pwd)"
OLD="${OLD:-$ROOT/../../target/release/llm-router}"   # build the pre-HYP-413 commit here
NEW="${NEW:-$ROOT/../../target/release/llm-router}"   # build the head under test here
DIR="$ROOT/upgrade"; DB="$DIR/router.db"
mkdir -p "$DIR"; rm -rf "$DIR"/* 
export ROUTER_MASTER_KEY='MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY='
export ROUTER_DB_PATH="$DB"
export ROUTER_BOOTSTRAP_ADMIN_EMAIL='qa-owner@example.test'
export ROUTER_BOOTSTRAP_ADMIN_PASSWORD='qa-fixture-password-123'
export LOG_FORMAT='json' RUST_LOG='info'   # info so the migration/snapshot lines are captured
csrf() { grep -o 'name="_csrf" value="[^"]*"' "$1" | head -1 | sed 's/.*value="//;s/"//'; }
boot() { # $1=binary $2=port $3=logfile
  ROUTER_BIND="127.0.0.1:$2" timeout 300 "$1" > "$3" 2>&1 &
  echo $!
}
wait_ready() { for i in $(seq 1 20); do curl -fsS -m 2 "http://127.0.0.1:$1/readyz" >/dev/null 2>&1 && return 0; sleep 0.5; done; return 1; }

echo "=== 1. boot OLD binary (a2ca8f1, migrations 1-4) on a fresh volume"
OP=$(boot "$OLD" 8090 "$DIR/old.log"); wait_ready 8090 || { echo "old never became ready"; cat "$DIR/old.log" | tail -5; exit 1; }
JAR="$DIR/jar.txt"
curl -sS -m 10 -c "$JAR" http://127.0.0.1:8090/login -o "$DIR/login.html"
T=$(csrf "$DIR/login.html")
curl -sS -m 10 -b "$JAR" -c "$JAR" -X POST http://127.0.0.1:8090/login --data-urlencode "_csrf=$T" \
  --data-urlencode "email=qa-owner@example.test" --data-urlencode "password=qa-fixture-password-123" -o /dev/null
curl -sS -m 10 -b "$JAR" http://127.0.0.1:8090/providers/dialog?preset=deepseek -o "$DIR/dlg.html"; T=$(csrf "$DIR/dlg.html")
curl -sS -m 10 -b "$JAR" -X POST http://127.0.0.1:8090/providers/preset/deepseek/enable \
  --data-urlencode "_csrf=$T" --data-urlencode "label=pre-upgrade" --data-urlencode "api_key=sk-FIXTURE-pre-upgrade-0f0f" -o /dev/null -D "$DIR/en.h"
curl -sS -m 10 -b "$JAR" http://127.0.0.1:8090/models/new -o "$DIR/mnew.html"; T=$(csrf "$DIR/mnew.html")
curl -sS -m 10 -b "$JAR" -X POST http://127.0.0.1:8090/models --data-urlencode "_csrf=$T" \
  --data-urlencode "alias=legacy-alias" --data-urlencode "target_strategy=fallback" --data-urlencode "sticky_limit=1" \
  --data-urlencode "provider_id=1" --data-urlencode "upstream_model=deepseek-chat" --data-urlencode "price_in=200000" \
  --data-urlencode "price_cached_in=" --data-urlencode "price_out=800000" --data-urlencode "context_window=65536" \
  -o /dev/null -D "$DIR/alias.h"
echo "old: provider+alias created -> $(grep -oE 'HTTP/[0-9.]+ [0-9]{3}.*' "$DIR/en.h" | head -1)"
echo "old migrations: $(sqlite3 "$DB" 'select max(version) from _sqlx_migrations;')"
echo "old tables: $(sqlite3 "$DB" 'select count(*) from sqlite_master where type="table";')"
echo "old alias row: $(sqlite3 "$DB" "select alias from model_alias;")"
kill "$OP" 2>/dev/null; sleep 1

echo
echo "=== 2. boot NEW binary on that SAME volume (migration 0005 with data present)"
NP=$(boot "$NEW" 8091 "$DIR/new.log"); wait_ready 8091 || { echo "new never became ready"; tail -5 "$DIR/new.log"; exit 1; }
echo "new migrations: $(sqlite3 "$DB" 'select max(version) from _sqlx_migrations;')"
echo "snapshot dir: $(ls -1 "$DIR/backup" 2>/dev/null | tr '\n' ' ')"
echo "snapshot size: $(du -h "$DIR"/backup/* 2>/dev/null | tail -1)"
echo "backfilled provider: $(sqlite3 "$DB" 'select name||" llm="||supports_llm||" dec="||supports_decision from provider;')"
echo "backfilled alias: $(sqlite3 "$DB" 'select alias||" plane="||plane from model_alias;')"
echo "snapshot has the pre-0005 shape: $(sqlite3 "$DIR"/backup/pre-migrate-0005-*.db 'select max(version) from _sqlx_migrations;' 2>/dev/null) migrations, plane column: $(sqlite3 "$DIR"/backup/pre-migrate-0005-*.db 'select count(*) from pragma_table_info("model_alias") where name="plane";' 2>/dev/null)"
kill "$NP" 2>/dev/null; sleep 1

echo
echo "=== 3. documented rollback: restore the snapshot, boot the OLD binary on it"
cp "$DIR"/backup/pre-migrate-0005-*.db "$DIR/rollback.db"
ROUTER_DB_PATH="$DIR/rollback.db" ; export ROUTER_DB_PATH
RP=$(boot "$OLD" 8092 "$DIR/rollback.log"); wait_ready 8092 || { echo "rollback binary never became ready"; tail -5 "$DIR/rollback.log"; exit 1; }
echo "rollback readyz: $(curl -fsS -m 3 http://127.0.0.1:8092/readyz)"
echo "rollback data intact: $(sqlite3 "$DIR/rollback.db" 'select alias from model_alias;') / provider: $(sqlite3 "$DIR/rollback.db" 'select name from provider;')"
kill "$RP" 2>/dev/null
echo
echo "=== migration log lines (new binary) ==="
grep -oE '"message":"[^"]*(migrat|snapshot|reconcile|plane)[^"]*"' "$DIR/new.log" | head -8
