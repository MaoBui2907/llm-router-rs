#!/usr/bin/env bash
# HYP-414 gate seed — same admin HTTP forms the UI posts, on a fresh DB.
set -u
ROOT="$(cd "$(dirname "$0")" && pwd)"
OUT="$ROOT/out"; R="http://127.0.0.1:8089"; JAR="$OUT/seed-cookies.txt"
mkdir -p "$OUT"; rm -f "$JAR"
csrf() { grep -o 'name="_csrf" value="[^"]*"' "$1" | head -1 | sed 's/.*value="//;s/"//'; }
status() { grep -oE 'HTTP/[0-9.]+ [0-9]{3}|location: [^ ]*' "$1" | tr '\n' ' '; echo; }

curl -sS -m 10 -c "$JAR" "$R/login" -o "$OUT/s-login.html"
T=$(csrf "$OUT/s-login.html")
curl -sS -m 10 -b "$JAR" -c "$JAR" -X POST "$R/login" --data-urlencode "_csrf=$T" \
  --data-urlencode "email=qa-owner@example.test" --data-urlencode "password=qa-fixture-password-123" \
  -o /dev/null -D "$OUT/s-login-post.h"
echo "login: $(status "$OUT/s-login-post.h")"

# Enable the verathos preset (capability decision) with its first key, through the dialog form.
curl -sS -m 10 -b "$JAR" "$R/providers/dialog?preset=verathos" -o "$OUT/s-dialog.html"
T=$(csrf "$OUT/s-dialog.html")
curl -sS -m 10 -b "$JAR" -X POST "$R/providers/preset/verathos/enable" \
  --data-urlencode "_csrf=$T" --data-urlencode "label=qa-verathos-primary" \
  --data-urlencode "api_key=vk-FIXTURE-verathos-primary-9f2c" -o /dev/null -D "$OUT/s-enable-verathos.h"
echo "enable verathos: $(status "$OUT/s-enable-verathos.h")"

# Point it at the mock upstream (same field the full config page posts).
curl -sS -m 10 -b "$JAR" "$R/providers/1" -o "$OUT/s-prov1.html"
T=$(csrf "$OUT/s-prov1.html")
curl -sS -m 10 -b "$JAR" -X POST "$R/providers/1" \
  --data-urlencode "_csrf=$T" --data-urlencode "name=verathos" --data-urlencode "display_name=Verathos Decide" \
  --data-urlencode "base_url=http://127.0.0.1:9400/v1" --data-urlencode "capabilities_posted=1" \
  --data-urlencode "supports_decision=1" --data-urlencode "api_key=" --data-urlencode "extra_headers=" \
  -o /dev/null -D "$OUT/s-prov1-post.h"
echo "provider 1 base_url: $(status "$OUT/s-prov1-post.h")"

# Extra keys for the retry matrix (401 / 429 markers understood by the mock).
for spec in "qa-broken-1|vk-FIXTURE-BROKEN-key-aa11" "qa-limited-1|vk-FIXTURE-LIMITED-key-bb22"; do
  L="${spec%%|*}"; K="${spec##*|}"
  curl -sS -m 10 -b "$JAR" "$R/providers/1" -o "$OUT/s-prov1.html"
  T=$(csrf "$OUT/s-prov1.html")
  curl -sS -m 10 -b "$JAR" -X POST "$R/providers/1/keys" --data-urlencode "_csrf=$T" \
    --data-urlencode "label=$L" --data-urlencode "api_key=$K" -o /dev/null -D "$OUT/s-key.h"
  echo "add key $L: $(status "$OUT/s-key.h")"
done

# LLM provider (deepseek preset) so the llm plane can be exercised and cross-plane tested.
curl -sS -m 10 -b "$JAR" "$R/providers/dialog?preset=deepseek" -o "$OUT/s-dialog2.html"
T=$(csrf "$OUT/s-dialog2.html")
curl -sS -m 10 -b "$JAR" -X POST "$R/providers/preset/deepseek/enable" \
  --data-urlencode "_csrf=$T" --data-urlencode "label=qa-llm-primary" \
  --data-urlencode "api_key=sk-FIXTURE-llm-primary-7b3d" -o /dev/null -D "$OUT/s-enable-ds.h"
echo "enable deepseek: $(status "$OUT/s-enable-ds.h")"
curl -sS -m 10 -b "$JAR" "$R/providers/2" -o "$OUT/s-prov2.html"
T=$(csrf "$OUT/s-prov2.html")
curl -sS -m 10 -b "$JAR" -X POST "$R/providers/2" \
  --data-urlencode "_csrf=$T" --data-urlencode "name=deepseek" --data-urlencode "display_name=DeepSeek API" \
  --data-urlencode "base_url=http://127.0.0.1:9400/v1" --data-urlencode "capabilities_posted=1" \
  --data-urlencode "supports_llm=1" --data-urlencode "api_key=" --data-urlencode "extra_headers=" \
  -o /dev/null -D "$OUT/s-prov2-post.h"
echo "provider 2 base_url: $(status "$OUT/s-prov2-post.h")"

# AC-2: the alias price comes from `GET /v1/models`, not from this script. Read the
# upstream catalogue (the pinned Verathos payload, served by the mock) and derive
# price_in for the model the alias points at.
M="http://127.0.0.1:9400"
curl -sS -m 10 "$M/v1/models" -o "$OUT/verathos-models.json"
price_in() { # $1=model id -> micro-USD per 1M input tokens
  node -e '
    const d=require("'"$OUT"'/verathos-models.json").data||[];
    const m=d.find(x=>x.id===process.argv[1]);
    if(!m){console.error("model "+process.argv[1]+" not in GET /v1/models");process.exit(1)}
    process.stdout.write(String(Math.round(m.price.usd_per_million_input_tokens*1e6)));
  ' "$1"
}
P_D3=$(price_in d3-mini) || { echo "cannot read d3-mini price from GET /v1/models"; exit 1; }
P_KEV=$(price_in kev-4b) || { echo "cannot read kev-4b price from GET /v1/models"; exit 1; }
echo "price_in from GET /v1/models: d3-mini=$P_D3 kev-4b=$P_KEV (micro-USD / 1M input)"

# Aliases: AC-2 alias, a patched-alias case, and an llm alias for cross-plane + regression.
curl -sS -m 10 -b "$JAR" "$R/models/new" -o "$OUT/s-models.html"
T=$(csrf "$OUT/s-models.html")
mk() {
  curl -sS -m 10 -b "$JAR" -X POST "$R/models" --data-urlencode "_csrf=$T" \
    --data-urlencode "alias=$1" --data-urlencode "plane=$2" --data-urlencode "target_strategy=fallback" \
    --data-urlencode "sticky_limit=1" --data-urlencode "provider_id=$3" --data-urlencode "upstream_model=$4" \
    --data-urlencode "price_in=$5" --data-urlencode "price_cached_in=" --data-urlencode "price_out=$6" \
    --data-urlencode "context_window=16384" -o /dev/null -D "$OUT/s-alias.h"
  echo "alias $1/$2: $(status "$OUT/s-alias.h")"
}
mk d3-mini decision 1 d3-mini "$P_D3" 0
mk qa-patch-dec decision 1 kev-4b "$P_KEV" 0
mk ds-flash-test llm 2 deepseek-chat 200000 800000

echo "--- provider rows ---"
sqlite3 -header -column "$ROOT/data/router.db" "select id,name,base_url,supports_llm,supports_decision,enabled from provider;"
echo "--- keys ---"
sqlite3 -header -column "$ROOT/data/router.db" "select id,provider_id,label,priority,enabled,api_key_last4 from provider_key;"
echo "--- aliases ---"
sqlite3 -header -column "$ROOT/data/router.db" "select id,alias,plane,enabled from model_alias;"
