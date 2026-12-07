#!/usr/bin/env bash
# Starts x32rm (site role, sim backend), logs in, checks /api/status, stops it.
# Usage: X32RM_WEB_PASSWORD=... scripts/smoke-test.sh path/to/x32rm
set -euo pipefail
bin=${1:-./target/release/x32rm}
port=18080
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
: "${X32RM_WEB_PASSWORD:?set X32RM_WEB_PASSWORD}"

printf 'state_dir = "%s/state"\n[web]\nbind = ["127.0.0.1:%s"]\n' "$tmp" "$port" > "$tmp/config.toml"
"$bin" -c "$tmp/config.toml" run &
pid=$!
for _ in $(seq 1 40); do
  curl -fs "http://127.0.0.1:$port/" >/dev/null && break
  sleep 0.25
done
curl -fs -c "$tmp/jar" -H 'content-type: application/json' \
  -d "{\"password\":\"$X32RM_WEB_PASSWORD\"}" "http://127.0.0.1:$port/api/login" >/dev/null
sleep 1
curl -fs -b "$tmp/jar" "http://127.0.0.1:$port/api/status" | tee "$tmp/status.json"
echo
grep -q '"running":true' "$tmp/status.json"
grep -q '"outputs":18' "$tmp/status.json"
curl -fs -b "$tmp/jar" "http://127.0.0.1:$port/api/config" | grep -q '"pending_restart":\[\]'
curl -fs -b "$tmp/jar" "http://127.0.0.1:$port/api/logs" | grep -q 'web UI on'
curl -fs -b "$tmp/jar" "http://127.0.0.1:$port/api/scenes" | grep -q '"n":99'
# Mutating calls without the CSRF header are refused.
test "$(curl -s -o /dev/null -w '%{http_code}' -b "$tmp/jar" -X POST "http://127.0.0.1:$port/api/restart")" = 403
kill -TERM "$pid"
wait "$pid"
echo "smoke test OK"
