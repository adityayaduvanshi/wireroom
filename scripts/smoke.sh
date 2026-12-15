#!/usr/bin/env bash
# Smoke test for the local stack.
#
#   scripts/smoke.sh            # docker compose up -d --build, then check
#   SKIP_UP=1 scripts/smoke.sh  # check an already running stack
#
# Checks: every service is healthy and ready, exposes Prometheus metrics, logs JSON; the gateway
# answers on its public port with request ids and problem+json; migrations and taxonomy are loaded.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

if [[ -f .env ]]; then
  set -a
  # shellcheck disable=SC1091
  source .env
  set +a
fi
gateway_port="${WIREROOM_GATEWAY_PORT:-8080}"
python_bin="$(command -v python3 || command -v python || true)"

failures=0
pass() { printf '  \033[32mok\033[0m   %s\n' "$1"; }
fail() { printf '  \033[31mFAIL\033[0m %s\n' "$1"; failures=$((failures + 1)); }

if [[ "${SKIP_UP:-0}" != "1" ]]; then
  echo "==> docker compose up"
  docker compose up -d --build --wait --wait-timeout 300 \
    postgres nats meilisearch redis ingest enricher gateway intel-worker
fi

echo "==> migrations and taxonomy"
if [[ "$(docker compose ps -a --format '{{.Service}} {{.ExitCode}}' migrate)" == "migrate 0" ]]; then
  pass "migrate job exited 0"
else
  fail "migrate job did not exit 0"
fi
countries="$(docker compose exec -T postgres psql -U wireroom -d wireroom -tAc 'SELECT count(*) FROM countries' | tr -d '[:space:]')"
if [[ "${countries:-0}" -ge 249 ]]; then pass "taxonomy synced ($countries countries)"; else fail "taxonomy not synced (countries=$countries)"; fi

http_status() { curl -s -o /dev/null -w '%{http_code}' --max-time 5 "$1" || true; }

check_service() {
  local service="$1" port="$2" name="$3"
  echo "==> $service"
  [[ "$(http_status "http://127.0.0.1:$port/healthz")" == "200" ]] && pass "/healthz" || fail "/healthz on :$port"
  local ready
  ready="$(curl -s --max-time 5 "http://127.0.0.1:$port/readyz" || true)"
  [[ "$ready" == *'"status":"ready"'* ]] && pass "/readyz ready" || fail "/readyz: $ready"
  local metrics
  metrics="$(curl -s --max-time 5 "http://127.0.0.1:$port/metrics" || true)"
  [[ "$metrics" == *"wireroom_build_info{"*"service=\"$name\""* ]] && pass "/metrics exposes wireroom_build_info" \
    || fail "/metrics missing wireroom_build_info for $name"
  local logs
  logs="$(docker compose logs --no-log-prefix --no-color "$service" 2>/dev/null | head -n 20)"
  if [[ -n "$python_bin" ]] && printf '%s\n' "$logs" | "$python_bin" -c '
import json, sys
lines = [l for l in sys.stdin.read().splitlines() if l.strip()]
assert lines, "no log lines"
for l in lines:
    json.loads(l)
'; then
    pass "logs are JSON lines"
  else
    fail "logs are not JSON lines"
  fi
}

check_service ingest 9101 wireroom-ingest
check_service enricher 9102 wireroom-enricher
check_service gateway 9103 wireroom-gateway
check_service intel-worker 9104 wireroom-intel-worker

echo "==> gateway public API (:$gateway_port)"
headers="$(curl -s -D - -o /dev/null --max-time 5 "http://127.0.0.1:$gateway_port/healthz" || true)"
[[ "$headers" == *" 200"* ]] && pass "/healthz 200" || fail "/healthz"
grep -qi '^x-request-id:' <<<"$headers" && pass "x-request-id header" || fail "x-request-id header missing"
problem="$(curl -s -D - --max-time 5 "http://127.0.0.1:$gateway_port/v1/does-not-exist" || true)"
grep -qi 'content-type: application/problem+json' <<<"$problem" && pass "unknown route -> problem+json" \
  || fail "unknown route is not problem+json"
[[ "$(http_status "http://127.0.0.1:$gateway_port/readyz")" == "200" ]] && pass "/readyz 200" || fail "/readyz"

echo "==> ingestion (M1): items flow from live feeds into Postgres and NATS ITEMS"
items=0
for _ in $(seq 1 60); do
  items="$(docker compose exec -T postgres psql -U wireroom -d wireroom -tAc 'SELECT count(*) FROM items' | tr -d '[:space:]')"
  [[ "${items:-0}" -gt 0 ]] && break
  sleep 5
done
[[ "${items:-0}" -gt 0 ]] && pass "items stored ($items)" || fail "no items stored after 5 minutes"
sources_total="$(docker compose exec -T postgres psql -U wireroom -d wireroom -tAc 'SELECT count(*) FROM sources WHERE removed_at IS NULL' | tr -d '[:space:]')"
[[ "${sources_total:-0}" -ge 200 ]] && pass "sources registered ($sources_total)" || fail "sources registered: $sources_total"
polled="$(docker compose exec -T postgres psql -U wireroom -d wireroom -tAc 'SELECT count(*) FROM source_state WHERE polls_total > 0' | tr -d '[:space:]')"
[[ "${polled:-0}" -gt 0 ]] && pass "source health recorded ($polled sources polled)" || fail "no source health recorded"
items_stream="$(curl -s --max-time 5 'http://127.0.0.1:8222/jsz?streams=true' | "${python_bin:-python3}" -c '
import json, sys
d = json.load(sys.stdin)
streams = [s for a in d.get("account_details", []) for s in a.get("stream_detail", [])]
print(next((s["state"]["messages"] for s in streams if s["name"] == "ITEMS"), 0))
' 2>/dev/null || echo 0)"
[[ "${items_stream:-0}" -gt 0 ]] && pass "ITEMS stream has messages ($items_stream)" || fail "ITEMS stream is empty"
# Events are keyed by their own id: several warnings may link the same area page (ADR-0015).
dupes="$(docker compose exec -T postgres psql -U wireroom -d wireroom -tAc "SELECT count(*) - count(DISTINCT url) FROM items WHERE url IS NOT NULL AND item_type <> 'event'" | tr -d '[:space:]')"
[[ "${dupes:-1}" -eq 0 ]] && pass "no duplicate URLs" || fail "$dupes duplicate URLs"

echo "==> filter API (M2)"
api="http://127.0.0.1:$gateway_port"
json_field() { "${python_bin:-python3}" -c "import json,sys; d=json.load(sys.stdin); print(eval(sys.argv[1], {'d': d}))" "$1" 2>/dev/null || echo ""; }
count="$(curl -s --max-time 10 "$api/v1/items?limit=5" | json_field 'len(d["data"])')"
[[ "$count" == "5" ]] && pass "GET /v1/items returns a page" || fail "GET /v1/items (count=$count)"
next="$(curl -s --max-time 10 "$api/v1/items?limit=5" | json_field 'd["meta"].get("next_cursor") is not None')"
[[ "$next" == "True" ]] && pass "cursor pagination" || fail "no next_cursor"
engine="$(curl -s --max-time 10 "$api/v1/items?q=the&limit=3" | json_field 'd["meta"]["engine"]')"
[[ "$engine" == "search" ]] && pass "full-text query served by the search engine" || fail "q engine: $engine"
problem="$(curl -s -D - -o /dev/null --max-time 5 "$api/v1/items?country=XX" || true)"
grep -q " 400" <<<"$problem" && grep -qi "application/problem+json" <<<"$problem" && pass "invalid filter -> 400 problem+json" \
  || fail "invalid filter handling"
grep -qi "^ratelimit-remaining:" <<<"$problem" && pass "RateLimit-* headers" || fail "RateLimit headers missing"
[[ "$(http_status "$api/openapi.json")" == "200" ]] && pass "/openapi.json" || fail "/openapi.json"
[[ "$(http_status "$api/docs")" == "200" ]] && pass "/docs" || fail "/docs"
status="$(curl -s --max-time 10 "$api/v1/system/status" | json_field 'd["status"]')"
[[ "$status" == "ok" ]] && pass "/v1/system/status ok" || fail "/v1/system/status: $status"
docs="$(curl -s --max-time 10 "$api/v1/system/status" | json_field 'd["search"]["documents"]')"
[[ "${docs:-0}" -gt 0 ]] && pass "search index has $docs documents" || fail "search index empty"

echo "==> real-time (M3)"
handshake="$(curl -s -i --max-time 3 -H 'Connection: Upgrade' -H 'Upgrade: websocket' -H 'Sec-WebSocket-Version: 13' \
  -H 'Sec-WebSocket-Key: d2lyZXJvb20tc21va2UtdGVzdA==' "$api/v1/ws" 2>/dev/null | head -1 || true)"
grep -q " 101" <<<"$handshake" && pass "WebSocket upgrade on /v1/ws" || fail "WebSocket upgrade: $handshake"
recent="$(curl -s --max-time 10 "$api/v1/items?limit=20" | json_field 'sorted(i["id"] for i in d["data"])[0]')"
sse="$(curl -s -N --max-time 5 -H "Last-Event-ID: $recent" "$api/v1/stream" 2>/dev/null || true)"
grep -q "^event: caught_up" <<<"$sse" && pass "SSE catch-up from Last-Event-ID" || fail "SSE catch-up"
grep -q "^event: item" <<<"$sse" && pass "SSE replays items" || fail "SSE replayed no items"
bad_ws="$(http_status "$api/v1/stream?country=XX")"
[[ "$bad_ws" == "400" ]] && pass "SSE rejects invalid filters" || fail "SSE invalid filter: $bad_ws"

echo "==> global enrichment (M4)"
trend="$(curl -s --max-time 10 "$api/v1/trending?window=72h&limit=5" | json_field 'd["meta"]["window_hours"]')"
[[ "$trend" == "72" ]] && pass "/v1/trending answers" || fail "/v1/trending: $trend"
stories="$(docker compose exec -T postgres psql -U wireroom -d wireroom -tAc 'SELECT count(*) FROM clusters' | tr -d '[:space:]')"
[[ "${stories:-0}" -gt 0 ]] && pass "story clusters exist ($stories)" || fail "no story clusters"
coverage="$(docker compose exec -T postgres psql -U wireroom -d wireroom -tAc "SELECT round(100.0*count(*) FILTER (WHERE category IS NOT NULL)/greatest(count(*),1)) FROM items WHERE item_type = 'news'" | tr -d '[:space:]')"
[[ "${coverage:-0}" -ge 50 ]] && pass "news items with a category: ${coverage}%" || fail "category coverage ${coverage}%"
cities="$(docker compose exec -T postgres psql -U wireroom -d wireroom -tAc "SELECT count(*) FROM items WHERE geo_precision = 'city'" | tr -d '[:space:]')"
[[ "${cities:-0}" -gt 0 ]] && pass "items placed at city level ($cities)" || fail "no city-level placements"
gdelt="$(docker compose exec -T postgres psql -U wireroom -d wireroom -tAc "SELECT count(*) FROM source_state WHERE source_id LIKE 'gdelt-%' AND polls_total > 0" | tr -d '[:space:]')"
[[ "${gdelt:-0}" -ge 1 ]] && pass "GDELT sources polled ($gdelt)" || fail "GDELT sources not polled yet"

echo "==> world-event layers (M4b)"
nlayers="$(curl -s --max-time 10 "$api/v1/layers" | json_field 'len(d["layers"])')"
[[ "${nlayers:-0}" -ge 6 ]] && pass "/v1/layers lists $nlayers layers" || fail "/v1/layers: $nlayers"
quakes=""
for _ in $(seq 1 30); do
  quakes="$(curl -s --max-time 10 "$api/v1/layers/earthquakes" | json_field 'len(d["features"])')"
  [[ "${quakes:-0}" -gt 0 ]] && break
  sleep 5
done
[[ "${quakes:-0}" -gt 0 ]] && pass "earthquake layer has features ($quakes)" || fail "earthquake layer empty"
events="$(curl -s --max-time 10 "$api/v1/items?layer=earthquakes,cyclones,wildfires&limit=1" | json_field 'len(d["data"])')"
[[ "$events" == "1" ]] && pass "layer filter shorthand works" || fail "layer filter: $events"
footprints="$(docker compose exec -T postgres psql -U wireroom -d wireroom -tAc "SELECT count(*) FROM items WHERE event_kind IS NOT NULL" | tr -d '[:space:]')"
[[ "${footprints:-0}" -gt 0 ]] && pass "event items stored ($footprints)" || fail "no event items"

echo "==> markets (M5)"
nmarkets="$(curl -s --max-time 10 "$api/v1/markets" | json_field 'len(d["markets"])')"
[[ "${nmarkets:-0}" -ge 10 ]] && pass "/v1/markets lists $nmarkets markets" || fail "/v1/markets: $nmarkets"
crypto=""
for _ in $(seq 1 24); do
  crypto="$(curl -s --max-time 10 "$api/v1/quotes?type=crypto" | json_field 'len(d["data"])')"
  [[ "${crypto:-0}" -gt 0 ]] && break
  sleep 5
done
[[ "${crypto:-0}" -gt 0 ]] && pass "live crypto quotes ($crypto symbols)" || fail "no crypto quotes"
candles="$(curl -s --max-time 10 "$api/v1/quotes/BTCUSDT/history?interval=1m&from=2h" | json_field 'len(d["data"])')"
[[ "${candles:-0}" -gt 0 ]] && pass "BTCUSDT 1m candles ($candles)" || fail "no BTCUSDT candles"
forex=""
for _ in $(seq 1 30); do
  forex="$(curl -s --max-time 10 "$api/v1/quotes?type=forex" | json_field 'len(d["data"])')"
  [[ "${forex:-0}" -gt 0 ]] && break
  sleep 5
done
[[ "${forex:-0}" -gt 0 ]] && pass "ECB forex pairs ($forex)" || fail "no forex quotes"

echo "==> test dashboard (M3b)"
dash="http://127.0.0.1:${WIREROOM_DASHBOARD_PORT:-3000}"
for _ in $(seq 1 30); do [[ "$(http_status "$dash/healthz")" == "200" ]] && break; sleep 2; done
page="$(curl -s --max-time 5 "$dash/" || true)"
grep -q '<div id="root">' <<<"$page" && pass "dashboard serves the app" || fail "dashboard page"
proxied="$(curl -s --max-time 10 "$dash/v1/items?limit=1" | json_field 'len(d["data"])')"
[[ "$proxied" == "1" ]] && pass "dashboard proxies /v1 to the gateway" || fail "dashboard /v1 proxy ($proxied)"
geo="$(curl -s --max-time 10 "$dash/v1/geo/items?limit=10" | json_field 'len(d["features"])')"
[[ "${geo:-0}" -gt 0 ]] && pass "items have map positions ($geo of 10)" || fail "no items with map positions"
dash_ws="$(curl -s -i --max-time 3 -H 'Connection: Upgrade' -H 'Upgrade: websocket' -H 'Sec-WebSocket-Version: 13' \
  -H 'Sec-WebSocket-Key: d2lyZXJvb20tc21va2UtdGVzdA==' "$dash/v1/ws" 2>/dev/null | head -1 || true)"
grep -q " 101" <<<"$dash_ws" && pass "WebSocket upgrade through the dashboard proxy" || fail "dashboard WebSocket proxy: $dash_ws"

echo
if [[ "$failures" -eq 0 ]]; then
  echo "smoke test passed"
else
  echo "smoke test FAILED ($failures check(s))"
  exit 1
fi
