# Deployment

One QM process owns one volatile registry of active rooms. Route every request and datagram for those rooms to it. Independent replicas have independent boot IDs and state. Process restarts end managed sessions. Certificate rotation and planned signing-key overlap preserve them.

| Stack | HTTPS API | WebTransport | QM host publications |
| --- | --- | --- | --- |
| [Standalone](../deploy/portainer.yml) | QM TLS | QM TLS | TCP and UDP |
| [Split](../deploy/split.yml) | Your reverse proxy | QM TLS | UDP only |
| [Fully proxied](../deploy/traefik.yml) | Traefik | Traefik forwards UDP to QM TLS | None |

All three run the same image. See the [Traefik and Portainer runbook](traefik.md) for the dedicated resolver, network and first issuance. **Even a read-only ACME mount exposes every secret in its file, including the account key. Never point QM at the shared store.**

## Production checklist

1. Use a dedicated service account or the supplied non-root image. Keep the demonstration backend, local CA overrides, test passes, fixture directory and developer signing keys off the QM host.
2. Provision an issuer-trusted certificate for the advertised hostnames. Mount only the necessary files read-only. Keep the registry writable only by the operator. Use a different signing key for each game and a separate key for TLS.
3. Set exact public URLs and origins. `GET /v2/info` is public and returns the boot ID, API and WebTransport URLs, audience, STUN list, protocol version, client timers and payload limits. Never put credentials in these values. Keep `/status`, `/metrics` and the other health endpoints on private loopback.
4. Authorize each admission on the game backend. Use `private` or `https` to prevent peer address negotiation. Disable query and body capture for sensitive routes at the proxy, application and tracing layers. Use a protected internal network for plaintext proxy traffic.
5. Validate as the runtime user with `qm check-config`. Confirm `qm healthcheck`, certificate status and an actual two-player connection from outside the deployment network. Test UDP failure, recovery and a certificate replacement on staging. Monitor expiry, rejected reloads, drops, memory and latency. Size limits under realistic load before opening ingress.

**Upgrading from inline Compose settings** — Put `games.json` and, for PEM mode, `chain.pem` and `tls.key` in the mounted directories for your stack. Remove inline values from shell, stack and dotenv settings. The supplied manifests omit `QM_TLS_CERT`, `QM_TLS_KEY` and `QM_GAMES_JSON` even when set on the host. Recreate containers and review old container metadata and logs for exposure. Rotate any exposed credentials. Native listeners now bind to loopback by default. Explicitly set both bind addresses for remote access. Check for signing key reuse before upgrading.

## Configure

The [complete variable table](environment.md), [.env.example](../.env.example), [local Compose](../compose.yaml) and [Portainer stack](../deploy/portainer.yml) are generated from the binary. QM reads its process environment and never searches for a dotenv file. A shell, container runtime or process supervisor supplies it. Unknown QM-prefixed variables and multiple nonempty sources for the same setting fail startup.

The default `QM_TLS_SOURCE=pem` has no Traefik dependency and never searches for an ACME file. Prefer `QM_TLS_CERT_FILE`, `QM_TLS_KEY_FILE` and `QM_GAMES_JSON_FILE` with read-only mounts. Each names an absolute path **inside** the runtime. The first contains a PEM certificate chain, leaf first. The second contains its matching unencrypted TLS key. Use a certificate covering the public QUIC hostname and, in direct mode, the API hostname. The third contains a JSON array. The following example uses placeholders. Replace each with a JSON-escaped P-256 public PEM and provision the matching private keys only on the game backends.

```json
[
  {
    "id":"guest","enabled":true,"players":2,"policy":"direct_first",
    "origins":["https://play.example"],
    "keys":{"a":"<P-256 SPKI PUBLIC KEY PEM>","b":"<next public key PEM>"},
    "quotas":{"rooms":64,"sessions":128,"rps":1000,"inbound_bps":1000000,"outbound_bps":2000000}
  },
  {
    "id":"club","enabled":true,"players":4,"policy":"private",
    "origins":["https://club.example"],
    "keys":{"a":"<independent P-256 SPKI PUBLIC KEY PEM>"}
  }
]
```

Each game origin must also appear in `QM_ORIGINS`. Use canonical HTTPS origins with no trailing slash, path, credentials, default port or wildcard. CSV fields have no extra whitespace. For this example set `QM_ORIGINS=https://play.example,https://club.example`. The operator sets `QM_AUDIENCE` on QM and the same value independently on each backend. Use unique game IDs. Key IDs are scoped by game. The optional quotas object may contain any subset of the five positive integers shown, each bounded by the corresponding service setting. Omitted quotas inherit service limits. The game player cap must be at least two and within `QM_MAX_PLAYERS`. Policies are `direct_first`, `relay_first`, `private` and `https`. See [path behavior](protocol.md).

Generate an independent ES256 key pair on each game backend. For a file-based backend, run the following from a private directory outside the checkout. The commands create a new directory and stop if it already exists.

```sh
(
  set -eu
  umask 077
  mkdir guest-a
  openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out guest-a/signing.pem
  openssl pkey -in guest-a/signing.pem -pubout -out guest-a/public.pem
)
```

Store the PKCS#8 signing key in the backend's secret store. Distribute only `public.pem` to the QM operator. QM rejects a signing key registered to multiple games or shared with its loaded P-256 TLS identity. Game IDs and key IDs accept 1–96 ASCII letters, digits, underscores or hyphens.

For planned rotation add the new key alongside the old key in the mounted registry. Verify the applied revision, switch the backend, then remove the old key after outstanding commands expire. Removing a key stops new commands. For emergency revocation set `enabled:false` and verify the game was disabled. This ends its managed sessions. Never give a developer's signing private key to QM, even as a mounted file.

### Process settings and secrets

Use the file settings for production. The binary also accepts inline standard base64 PEM in `QM_TLS_CERT` and `QM_TLS_KEY` and plain JSON in `QM_GAMES_JSON` for compatibility. Base64 offers no confidentiality. Process inspection, crash dumps, shell tracing and rendered container configuration can reveal these values. Keep them out of dotenv files and CI. Use `docker compose config -q` for checks without printing the rendered stack. A successful `qm check-config` validates inputs and key match. Verify DNS, reachability and client trust separately.

### Network modes

Native defaults are `127.0.0.1:8443` for both `QM_HTTP_BIND` and `QM_QUIC_BIND`. To serve other hosts, bind to the intended interface and open only the required ports. Compose sets wildcard **container** listeners and restricts published **host** ports to loopback by default. For direct `docker run`, set both container bind addresses explicitly.

* Direct mode serves HTTPS over TCP and HTTP/3 over UDP with TLS 1.3 in QM. Set `QM_HTTPS_URL=https://qm.example:8443` and `QM_WT_URL=https://qm.example:8443/v2/transport` to match public addressing. Only one UDP port is required. `QM_STUN_URLS` can contain comma-separated `stun:host:port` values. Empty uses host candidates only. No default third-party servers are contacted.
* Proxy mode changes **only** the TCP listener to plaintext HTTP/1.1. Set `QM_PROXY=true` and restrict `QM_TRUSTED_CIDRS` to specific proxy networks, preferably individual /32 or /128 addresses. Protect the hop on an isolated network and restrict the port to the proxy. The public URL stays HTTPS. The terminating proxy must disable early data, strip client-supplied forwarding headers, then set exactly one `X-Forwarded-For` IP and `X-Forwarded-Proto: https`. QM rejects untrusted socket peers, lists of IPs, missing headers and Early-Data. Preserve Origin, disable caching and body logging, and set upstream timeouts above poll plus handshake time. Keep `QM_TRUSTED_CIDRS` empty in direct mode.
* In split mode publish UDP directly to QM. Use the same external bridge as the proxy, set `EDGE_IP` to its actual static IPv4 address, point its HTTP service to `http://qm-backend:8080`, and set `QUIC_HOST` and `QUIC_PORT` on the Docker host. Mount `PEM_DIR` with chain.pem and tls.key, and `REGISTRY_DIR` with games.json. Use `API_NAME`, `API_SUFFIX`, `WT_NAME` and `WT_PORT` for public addressing. For example, an existing proxy can keep both TCP and UDP 443, serve the API at `https://qm.example`, and leave `https://qm.example:8443/v2/transport` to QM. Never route HTTP/3 to the plaintext API port. The browser needs CSP connect-src access to both public origins.

When upgrading, replace any saved `QM_WT_URL` override with the new `/v2/transport` endpoint and update the server and browser SDKs together. [Migration steps](protocol.md#game-client-migration) cover custom integrations.

### Capacity and lifecycle

`QM_HEALTH_PORT` must differ from the TCP port. It binds IPv4 loopback only. `GET /health` is liveness and `GET /ready` checks readiness. `qm healthcheck` queries readiness using TCP. Optional `GET /metrics` on that same private listener exposes room and player counts without labels. Do not publish this port. Logs include lifecycle and redacted reload diagnostics. SIGINT and SIGTERM stop acceptance, cancel polls, close relay links and drain requests for up to `QM_SHUTDOWN_S`.

Keep reconnect grace longer than poll plus heartbeat, transition timeout at least the probe timeout and probe timeout at least the heartbeat interval. QM and the SDK check each QUIC link for missed round trips over two probe intervals. `QM_RELAY_RETRY_MS` sets the browser delay after a failed attempt (default 5000 ms). Budget for a probe, echo and confirmation per active link per heartbeat, as well as idle HTTPS latency samples. Existing manifests can omit the new variable. Keep batch within queue depth and request size at least 1024 bytes larger than the maximum event. Account for actual JSON escaping, SDP, certificates and headers when tuning request and transport limits. A session expires at its absolute deadline or after the reconnect grace without authenticated exchange activity. Empty rooms with no reservations expire after idle cleanup. Sweeps run on the cleanup interval.

Rate limits count decoded HTTP request bodies and application datagram bytes. There is a global ingress and egress budget per one-second window, plus per-game budgets. Unauthenticated traffic cannot spend a game budget by naming a game. Shared source and global limits still apply. Each outgoing application response and each forwarded datagram copy consumes egress. Network overhead, TLS handshakes, private health checks and direct peer traffic are outside this accounting. Request and frame counts allow `QM_BURST` extra per IP and game per window. Count users behind shared NAT when sizing. `QM_MAX_COMMANDS` bounds each of the live replay and operation caches. Rate shaping at the network edge is still useful. Size RAM for queued JSON, serialization buffers, room fanout and TLS connections. The supplied container limits are a starting point, not a measured capacity guarantee.

## Docker Standalone and Portainer

The pinned Alpine builder compiles QM for musl. The pinned distroless static runner adds `/qm` and the [MIT License](../LICENSE) at `/usr/share/doc/quicmultiplayer/LICENSE`. Its entrypoint and health check execute the binary directly.

Build locally, then transfer the archive through your normal private channel if the Docker host is different. No registry is required.

```sh
docker build -t quicmultiplayer:local .
docker image inspect quicmultiplayer:local --format '{{.Os}}/{{.Architecture}} {{.Size}} bytes'
docker save -o quicmultiplayer.tar quicmultiplayer:local
# On the target Docker host
docker load -i quicmultiplayer.tar
```

Use [deploy/portainer.yml](../deploy/portainer.yml) as a Docker Standalone stack. Disable pulling for a local tag. Supply non-secret settings in the stack environment. Place only `chain.pem`, `tls.key` and `games.json` in `SECRET_DIR` on the Docker host. The stack mounts this directory at `/run/qm:ro`. For an ordinary Linux host without user mapping, one option is a root-owned directory with group 65532, mode 0750, and root-owned files with group 65532, mode 0640. Restrict membership in that group. Adjust for user namespaces and preserve ownership and modes on replacement.

For a standalone Compose deployment, prepare a private settings file outside the checkout, for example `/etc/qm/standalone.env`. Substitute the host interface, DNS names, registry origins and image reference. The example uses a documentation-only IP and assumes an existing local image.

```dotenv
SECRET_DIR=/srv/qm/runtime
HTTP_HOST=192.0.2.10
QUIC_HOST=192.0.2.10
QM_HTTPS_URL=https://qm.example.com:8443
QM_WT_URL=https://qm.example.com:8443/v2/transport
QM_ORIGINS=https://play.example,https://club.example
```

Run from a clean shell with no exported development settings. Verify the configuration before starting the service.

```sh
docker compose -p qm --env-file /etc/qm/standalone.env -f deploy/portainer.yml config -q
docker compose -p qm --env-file /etc/qm/standalone.env -f deploy/portainer.yml run --rm --no-deps qm check-config
docker compose -p qm --env-file /etc/qm/standalone.env -f deploy/portainer.yml up -d --pull never --wait
docker compose -p qm --env-file /etc/qm/standalone.env -f deploy/portainer.yml exec -T qm /qm healthcheck
```

Use the root `compose.yaml` for local development with the generated mount. Avoid importing `.env.example` wholesale into Compose, as native bind defaults override container settings. A remote daemon resolves bind paths on **its host**. Use `tests/smoke.sh` to test with a disposable Docker volume.

| Stack-only setting | Default | Type, constraints and effect |
| --- | --- | --- |
| IMAGE_REF | quicmultiplayer:local | image reference already available on host |
| SECRET_DIR | ./.local/dev/mount locally or /srv/qm/runtime standalone | Host directory mounted read-only at /run/qm |
| HTTP_HOST, QUIC_HOST | 127.0.0.1 | specific host bind IPs, set separately for public ingress |
| HTTP_PORT, QUIC_PORT | 8443 | host TCP and UDP ports, 1–65535 |
| HTTP_TARGET, QUIC_TARGET | 8443 | match QM bind ports, 1024–65535 |
| CPU_LIMIT, MEM_LIMIT | 2.0, 512m | positive CPU quota and Docker memory size |
| LOG_SIZE, LOG_FILES | 10m, 3 | positive Docker log size and count |
| PIDS_LIMIT | 128 | positive process count |
| STOP_GRACE | 15s | duration longer than QM shutdown grace |

These variables are consumed by Compose, outside the QM environment. Shell or stack values override the defaults. Recreate the container to apply changes. All QM manifests drop capabilities, forbid privilege escalation, use a read-only root filesystem, cap processes and logs, run the non-root distroless image and use an unless-stopped restart policy. The health check runs every 15 seconds with a 3-second timeout and three retries.

### Live changes

Use an absolute path to a regular file. Mount each parent directory read-only. Single-file bind mounts may stay attached to an old inode after a rename. Write replacement files privately in the directory and rename into place. Each file is limited to 4 MiB. TLS uses 1–16 leaf-first certificates (256 KiB total PEM), a single unencrypted rustls-compatible private key (32 KiB PEM), a valid time interval across the chain and a matching public key. Browser trust still depends on the issuer and chain.

QM watches parent directories, debounces changes for `QM_RELOAD_DEBOUNCE_MS` and reopens files by path. It retries incomplete updates four times in total, with 50, 100 and 200 ms delays. `QM_TLS_RELOAD_INTERVAL_S` schedules a full rescan after each attempt cycle, including on mounts without notifications. A complete validated snapshot applies under the room lock. Unchanged material is skipped. One invalid source blocks all changes in that snapshot, **including registry revocations**. Check the applied revision, correct the invalid file promptly and use a controlled restart with valid inputs if needed.

* Replacing a valid PEM pair or Traefik JSON updates new TLS handshakes on both listeners where applicable. QM disables TLS session resumption and early data. Existing authenticated connections continue. Expired material cannot serve a new handshake. A valid replacement restores service automatically.
* Replacing `QM_GAMES_JSON_FILE` retains memberships on key or quota changes. Disabling or deleting a game closes its rooms and relay links. Changing a game policy, lowering its player cap below a room's capacity or dropping an occupied origin retires incompatible rooms. Unrelated games continue. Existing peer-to-peer connections are outside QM's control.
* Recreate for **any process environment change**, including source, file paths, inline material, endpoints, origins, quotas outside the registry, log, viewer or timer settings. Container environment values stay fixed. Mount and publication changes also require recreation. A QM restart invalidates every boot-bound command and session.

### Local operations

With the local Compose project running, the following commands use only the binary in the image. For Portainer substitute its QM container ID. A native viewer only needs the running service's `QM_HEALTH_PORT` in the same network namespace.

```sh
cid=$(docker compose ps -q qm)
docker exec "$cid" /qm check-config
docker exec "$cid" /qm healthcheck
docker exec "$cid" /qm status --json
docker exec -it "$cid" /qm tui
```

`check-config` reads the current files in a fresh process without binding. It returns nonzero on invalid inputs or pending issuance. `status --json` reports what PID 1 has actually applied. The viewer only requests the read-only loopback `/status` snapshot on demand. Keep the network namespace private. A user with Docker exec privileges has greater access than the viewer itself.

| Probe | Success means |
| --- | --- |
| `/health` | Process is responding |
| `/ready` and `qm healthcheck` | API can accept the configured hop. Proxy mode also needs a working upstream TLS terminator for clients to reach it. |
| `/certificate` | QM has a time-valid certificate for new TLS handshakes. Public UDP reachability still needs a per-seat probe. |

Use Tab, Shift-Tab or Left/Right for Overview, Games, Rooms, Certificate and Configuration. Up/Down scroll. Type `/` to start a case-insensitive filter, Enter to finish, `/` then Enter to clear, `r` to refresh, `c` for compact mode, and `q`, Esc or Ctrl+C to exit. Narrow windows switch to compact automatically. Resize redraws the screen. `QM_TUI_REFRESH_MS` sets the polling interval while viewing. `QM_TUI_COMPACT` sets the initial layout.

Status caps each game and room list at `QM_STATUS_ROWS`, player samples at 1024 and the viewer response at 4 MiB. `truncated` flags capped results. Room references are diagnostic numbers. Overview path counts are **players**. Overview traffic covers the previous accounting second. Game byte counters cover the current second. Drops and errors count service events.

The Rooms tab and `rooms[].players[]` in JSON show each seat's path, local generation, health and last failure. A room's `generation` and `reason` describe membership. The old room-wide `path` and `server_quic` fields are retired. Update any local monitoring that used them. Server RX/TX counters include authenticated exchange and datagram messages and bytes for a seat, including control traffic. They span transport changes and resume. They exclude protocol headers, admission, stream authentication and traffic between peers.

| Path | RTT and loss source | Other counters |
| --- | --- | --- |
| QUIC | Server connection RTT and lost/sent QUIC packets on this connection | QM RX/TX |
| HTTPS | Client request RTT and failed/sent non-poll exchanges | QM RX/TX |
| Direct | Client probe RTT and missed/sent peer probes | QM RX/TX plus client-reported RTC application bytes |

A dash means no sample. HTTPS request failures and peer probe misses are application measurements. Only QUIC shows server packet loss. Browser reports are untrusted diagnostics and have no role in admission, rate limits or challenge verification. Failures use fixed codes. No tokens, room identifiers, IPs, game payloads or SDP are needed in the viewer.

Certificate states are `waiting` for first issuance, `healthy`, `expiring` within `QM_TLS_WARN_BEFORE_S`, and `degraded` on a rejected snapshot or expiry. Inspect `quic_ready` separately because a retained good certificate may still be valid. Scan, expiry and last-applied timestamps use Unix seconds. A successful unchanged scan does not advance the revision.
