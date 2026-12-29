#!/usr/bin/env bash
set -euo pipefail
source scripts/env.sh
export QM_HTTP_BIND=127.0.0.1:8443 QM_QUIC_BIND=127.0.0.1:8443
target/debug/qm check-config
service=""
demo=""
cleanup(){
  if [[ -n "$demo" ]]; then kill "$demo" 2>/dev/null || true; fi
  if [[ -n "$service" ]]; then kill "$service" 2>/dev/null || true; fi
}
trap cleanup EXIT
start(){
  target/debug/qm &
  service=$!
  for _ in {1..40}; do
    kill -0 "$service"
    if target/debug/qm healthcheck 2>/dev/null; then return; fi
    sleep 0.1
  done
  exit 1
}
start
npm test
if [[ "${BROWSERS:-1}" == 1 ]]; then
  node examples/demo.mjs &
  demo=$!
  sleep 1
  kill -0 "$demo"
  npm run e2e
fi
node tests/restart.mjs
kill -TERM "$service"
wait "$service"
service=""
if [[ "${BROWSERS:-1}" == 1 ]]; then
  # Reuse the disposable registry with alternate policies in a separate
  # process. No changes to the files being watched by the demo or QM.
  export QM_GAMES_JSON
  QM_GAMES_JSON=$(node -e 'const games=require("./.local/dev/games.json"); for(const g of games)g.policy=g.id==="guest"?"relay_first":"https"; console.log(JSON.stringify(games))')
  unset QM_GAMES_JSON_FILE
  start
  node tests/browser.mjs policies
  kill -TERM "$service"
  wait "$service"
  service=""
  unset QM_GAMES_JSON
  source scripts/env.sh
  kill "$demo"
  wait "$demo" || true
  export DEMO_WT=https://127.0.0.1:18444
  export QM_WT_URL="$DEMO_WT/v2/transport" QM_TRANSITION_MS=2500
  start
  node examples/demo.mjs &
  demo=$!
  sleep 1
  node tests/browser.mjs blackhole
  kill -TERM "$service"
  wait "$service"
  service=""
fi
export QM_PROXY=true QM_TRUSTED_CIDRS=127.0.0.1/32
start
node --input-type=module <<'JS'
import assert from 'node:assert/strict'
const url='http://127.0.0.1:8443/v2/info'
const headers={'x-forwarded-for':'192.0.2.1','x-forwarded-proto':'https'}
assert.equal((await fetch(url)).status,403)
assert.equal((await fetch(url,{headers})).status,200)
assert.equal((await fetch(url,{headers:{...headers,'x-forwarded-proto':'http'}})).status,403)
assert.equal((await fetch(url,{headers:{...headers,'x-forwarded-for':'192.0.2.1, 192.0.2.2'}})).status,403)
assert.equal((await fetch(url,{headers:{...headers,'early-data':'1'}})).status,403)
console.log('proxy header checks passed')
JS
