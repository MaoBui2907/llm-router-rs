#!/usr/bin/env bash
# HYP-414 gate harness — data plane probes against the real binary + mock upstream.
# Evidence lands in ./out/*.txt; the client key is written to ./out/client_key (mode 600)
# and never printed.
set -u
ROOT="$(cd "$(dirname "$0")" && pwd)"
OUT="$ROOT/out"
R="http://127.0.0.1:8089"
M="http://127.0.0.1:9400"
mkdir -p "$OUT"
JAR="$OUT/cookies.txt"
rm -f "$JAR"

csrf() { grep -o 'name="_csrf" value="[^"]*"' "$1" | head -1 | sed 's/.*value="//;s/"//'; }

# ---- admin login -----------------------------------------------------------
curl -sS -m 10 -c "$JAR" "$R/login" -o "$OUT/login.html"
T=$(csrf "$OUT/login.html")
curl -sS -m 10 -b "$JAR" -c "$JAR" -X POST "$R/login" \
  --data-urlencode "_csrf=$T" \
  --data-urlencode "email=qa-owner@example.test" \
  --data-urlencode "password=qa-fixture-password-123" \
  -o "$OUT/login-post.html" -D "$OUT/login-post.headers" -w "login_http=%{http_code}\n" > "$OUT/login.status"

# ---- create a client key (monthly cap 1 USD) --------------------------------
curl -sS -m 10 -b "$JAR" "$R/keys/new" -o "$OUT/key-new.html"
T=$(csrf "$OUT/key-new.html")
curl -sS -m 10 -b "$JAR" -c "$JAR" -X POST "$R/keys" \
  --data-urlencode "_csrf=$T" \
  --data-urlencode "label=qa-gate-run2" \
  --data-urlencode "quota_period=month" \
  --data-urlencode "quota_limit=1000000" \
  --data-urlencode "warn_ratio_pct=80" \
  -o /dev/null -D "$OUT/key-post.headers"
REVEAL=$(grep -i '^location:' "$OUT/key-post.headers" | tr -d '\r' | awk '{print $2}')
curl -sS -m 10 -b "$JAR" "$R$REVEAL" -o "$OUT/key-reveal.html"
grep -oE 'sk-lr-[A-Za-z0-9_-]{20,}' "$OUT/key-reveal.html" | head -1 > "$OUT/client_key"
chmod 600 "$OUT/client_key"
echo "client_key_len=$(wc -c < "$OUT/client_key")" >> "$OUT/login.status"

# a key whose monthly cap is 1 micro-USD, to prove the quota gate on this plane
curl -sS -m 10 -b "$JAR" "$R/keys/new" -o "$OUT/key-new2.html"
T=$(csrf "$OUT/key-new2.html")
curl -sS -m 10 -b "$JAR" -X POST "$R/keys" \
  --data-urlencode "_csrf=$T" --data-urlencode "label=qa-gate-tight" \
  --data-urlencode "quota_period=month" --data-urlencode "quota_limit=1" \
  -o /dev/null -D "$OUT/key-post2.headers"
REVEAL2=$(grep -i '^location:' "$OUT/key-post2.headers" | tr -d '\r' | awk '{print $2}')
curl -sS -m 10 -b "$JAR" "$R$REVEAL2" -o "$OUT/key-reveal2.html"
grep -oE 'sk-lr-[A-Za-z0-9_-]{20,}' "$OUT/key-reveal2.html" | head -1 > "$OUT/client_key_tight"
chmod 600 "$OUT/client_key_tight"
echo "tight_key_len=$(wc -c < "$OUT/client_key_tight")" >> "$OUT/login.status"

# ---- AC-2 happy path: one decision request --------------------------------
cat > "$OUT/request.json" <<'JSON'
{"model":"d3-mini","state":"Khách đòi hoàn tiền 🌏 — billed twice for March,\n\"refund today\" hoặc huỷ hợp đồng.","questions":{"team":{"type":"choice","criteria":{"billing":"refunds","technical":"bugs"}},"urgency":{"type":"score","criteria":["low","normal","high"]},"churn":{"type":"noul","instructions":"Does the client threaten to cancel?"}},"temperature":0.70,"metadata":{"trace":"abc\\ndef\u00e9","n":12345678901234},"nested":{"list":[1,2.50,null,true,{"deep":"值"}]}}
JSON
KEY=$(cat "$OUT/client_key")
curl -sS -m 15 -X POST "$R/v1/systemone" \
  -H "authorization: Bearer $KEY" -H 'content-type: application/json' \
  --data-binary @"$OUT/request.json" \
  -D "$OUT/ac2.headers" -o "$OUT/ac2.body.json" -w "ac2_http=%{http_code} bytes=%{size_download} ttfb=%{time_starttransfer}\n" \
  > "$OUT/ac2.status"

# ---- AC-3 patched alias: byte diff ----------------------------------------
cat > "$OUT/request-patch.json" <<'JSON'
{"model":"qa-patch-dec","state":{"ticket":"billing duplicate"},"questions":{"team":{"type":"choice","criteria":{"billing":"refunds"}}}}
JSON
curl -sS -m 15 -X POST "$R/v1/systemone" \
  -H "authorization: Bearer $KEY" -H 'content-type: application/json' \
  --data-binary @"$OUT/request-patch.json" \
  -D "$OUT/ac3.headers" -o "$OUT/ac3.body.json" -w "ac3_http=%{http_code}\n" > "$OUT/ac3.status"

# ---- AC-5 cross-plane ------------------------------------------------------
printf '%s' '{"model":"ds-flash-test","messages":[{"role":"user","content":"ping"}]}' > "$OUT/llm-on-decision.json"
curl -sS -m 15 -X POST "$R/v1/systemone" -H "authorization: Bearer $KEY" -H 'content-type: application/json' \
  --data-binary @"$OUT/llm-on-decision.json" -o "$OUT/ac5-llm-on-decision.body" -w "ac5a_http=%{http_code}\n" > "$OUT/ac5a.status"
printf '%s' '{"model":"d3-mini","state":"x","questions":{"a":{"type":"noul"}}}' > "$OUT/decision-on-chat.json"
curl -sS -m 15 -X POST "$R/v1/chat/completions" -H "authorization: Bearer $KEY" -H 'content-type: application/json' \
  --data-binary @"$OUT/decision-on-chat.json" -o "$OUT/ac5-decision-on-chat.body" -w "ac5b_http=%{http_code}\n" > "$OUT/ac5b.status"

# ---- LLM regression: one chat request -------------------------------------
curl -sS -m 15 -X POST "$R/v1/chat/completions" -H "authorization: Bearer $KEY" -H 'content-type: application/json' \
  --data-binary @"$OUT/llm-on-decision.json" -o "$OUT/chat.body.json" -w "chat_http=%{http_code}\n" > "$OUT/chat.status"

# ---- 308 alias -------------------------------------------------------------
curl -sS -m 15 -X POST "$R/systemone" -H "authorization: Bearer $KEY" -H 'content-type: application/json' \
  --data-binary @"$OUT/request.json" -o /dev/null -D "$OUT/ac-redirect.headers" -w "redirect_http=%{http_code}\n" > "$OUT/redirect.status"

# ---- AC-4 quota: tight key, two decision requests -------------------------
KEYT=$(cat "$OUT/client_key_tight")
rm -f "$OUT/ac4.status"   # append target: a re-run must not inherit the previous run's lines
for i in 1 2; do
  curl -sS -m 15 -X POST "$R/v1/systemone" -H "authorization: Bearer $KEYT" -H 'content-type: application/json' \
    --data-binary @"$OUT/request.json" -o "$OUT/ac4-q$i.body" -D "$OUT/ac4-q$i.headers" -w "q$i=%{http_code}\n" >> "$OUT/ac4.status"
done
cat "$OUT/ac4.status" 2>/dev/null
cat "$OUT"/ac2.status "$OUT"/ac3.status "$OUT"/ac5a.status "$OUT"/ac5b.status "$OUT"/chat.status "$OUT"/redirect.status "$OUT"/login.status
