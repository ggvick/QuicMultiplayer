#!/usr/bin/env bash
# Works even if the daemon cannot mount client paths. No published ports.
set -euo pipefail
image=${TEST_IMAGE:-quicmultiplayer:local}
docker_cmd=(docker)
if ! docker info >/dev/null 2>&1; then docker_cmd=(sudo -n docker); fi
engine(){ "${docker_cmd[@]}" "$@"; }
engine compose config -q
engine compose -f deploy/portainer.yml config -q
engine image inspect "$image" --format '{{.Size}} bytes {{.Os}}/{{.Architecture}}'
volume=$(engine volume create)
seed=""
id=""
client=""
cleanup(){
  if [[ -n "$client" ]]; then engine rm -f "$client" >/dev/null; fi
  if [[ -n "$id" ]]; then engine rm -f "$id" >/dev/null; fi
  if [[ -n "$seed" ]]; then engine rm -f "$seed" >/dev/null; fi
  engine volume rm "$volume" >/dev/null
}
trap cleanup EXIT
seed=$(engine create --network none -v "$volume:/runtime" node:24-bookworm-slim true)
tar --owner=65532 --group=65532 --mode=600 -C .local/dev -cf - chain.pem tls.key games.json |
  engine cp -a - "$seed":/runtime
id=$(engine run -d --network none --read-only --cap-drop ALL --security-opt no-new-privileges \
  --pids-limit 128 --memory 512m --cpus 2 --health-interval 2s -v "$volume:/run/qm:ro" \
  -e QM_TLS_CERT_FILE=/run/qm/chain.pem -e QM_TLS_KEY_FILE=/run/qm/tls.key \
  -e QM_GAMES_JSON_FILE=/run/qm/games.json "$image")
for _ in {1..30}; do
  if [[ "$(engine inspect --format '{{.State.Health.Status}}' "$id")" == healthy ]]; then break; fi
  sleep 0.5
done
engine inspect --format '{{.Config.User}} {{.HostConfig.ReadonlyRootfs}} {{.State.Health.Status}}' "$id" | grep -x '65532:65532 true healthy'
engine exec "$id" /qm status --json >/dev/null
engine exec "$id" /qm healthcheck
client=$(engine create --user 1000:1000 --network "container:$id" --cap-drop ALL --security-opt no-new-privileges -w /proof -e NODE_EXTRA_CA_CERTS=/proof/.local/dev/chain.pem node:24-bookworm-slim node --test tests/sdk.test.ts)
tar --owner=1000 --group=1000 -cf - node_modules/{@qm,jose} sdk/{browser,server}/{dist,package.json} package.json crates/qm-protocol/vectors.json tests/sdk.test.ts .local/dev/{chain.pem,guest-a.pem,guest-b.pem,club-a.pem} | engine cp - "$client":/proof
engine start "$client" >/dev/null
status=$(engine wait "$client")
engine logs "$client"
test "$status" = 0
engine stop -t 15 "$id" >/dev/null
engine inspect --format '{{.State.ExitCode}}' "$id" | grep -x '0'
engine logs "$id" 2>&1 | grep '"drained":true'
