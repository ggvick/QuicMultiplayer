# Traefik and Portainer runbook

**A read-only ACME mount exposes every key in the file, including the ACME account key.** Parser filtering offers no protection if QM is compromised. Use a new, dedicated resolver with its own account, persistent directory and store containing only the QM certificate. Keep all existing resolvers and stores separate. Only Traefik writes this store. Never mount the main proxy directory, other certificates, provider credentials or Docker socket into QM. If this trust boundary is unacceptable, use the [PEM deployment](deployment.md).

All names, networks, addresses, ports and paths below are replaceable examples. For the fully proxied stack use one DNS-only name, `qm.example.com`, for HTTPS on TCP 443 and WebTransport on UDP 8443. Both map to **Traefik alone**. QM publishes zero host ports. The same certificate covers the hostname on both ports.

## 1. Plan the two hops

| Public endpoint | Example Traefik host → listener | Private bridge target |
| --- | --- | --- |
| `https://qm.example.com` | TCP 443 → 10443 | `http://qm-backend:8080` |
| `https://qm.example.com:8443/v1/transport` | UDP 8443 → 18443 | `qm-backend:8443` over UDP |

Use an A record and an AAAA record only where IPv6 also works. Bypass HTTP-only DNS proxying. Use an available UDP socket. TCP 443 and UDP 443 can coexist when UDP 443 is free. An existing HTTP/3 listener already using UDP 443 requires another UDP address or port. UDP routing is by entry point and session. It cannot choose an upstream by HTTP path or hostname. Keep the UDP session timeout comfortably above heartbeat and probe gaps. Use `QM_WT_URL=https://qm.example.com/v1/transport` for public port 443, omitting the default port.

Keep the plaintext HTTP listener private. Only allow the actual proxy address in `QM_TRUSTED_CIDRS`. Strip untrusted incoming forwarding headers. Supply exactly one client IP in `X-Forwarded-For` and `X-Forwarded-Proto: https`. Preserve `Origin`, disable early data and caching, and allow more than `QM_POLL_MS + QM_HANDSHAKE_MS` for responses. Leave enough margin for upstream and network latency. The UDP service forwards encrypted QUIC packets unchanged. QM sees the proxy IP for those packets. Size `QM_SOURCE_RPS` and `QM_BURST` for aggregate relay traffic and retain per-game and global quotas. Keep one backend per set of rooms.

## 2. Prepare a dedicated volume and bridge

The following Linux example assumes a **new** directory, an unused subnet, a Docker host without user remapping and an existing trusted parent `/srv/qm`. Check both values first. Run only on the intended host.

```sh
docker network create --driver bridge --subnet 172.29.47.0/24 qm-edge
test ! -e /srv/qm/acme && sudo install -d -m 0700 -o 65532 -g 65532 /srv/qm/acme
```

Use the same external Docker bridge on the two stacks and reserve `172.29.47.2` for the proxy. Limit membership to trusted containers. Traefik needs outbound access to DNS and the issuer. Both example processes use UID and GID 65532. Traefik creates its own `0600` store. Check execute permission on directory components visible to each process, read access for QM and write access for Traefik. With user namespaces or rootless Docker, calculate each container UID's mapped host owner. Matching numbers in two different mappings may refer to different host users. Keep restrictive permissions. If an existing root-owned resolver is inaccessible, leave it alone. Use a dedicated compatible instance or separately managed PEM files. Never give QM root, DAC bypass or world-readable secrets.

| Location | Example path | Permissions |
| --- | --- | --- |
| Docker host | `/srv/qm/acme/acme.json` | Dedicated persistent directory |
| Traefik | `/data/qm/acme.json` | Parent mounted read-write |
| QM | `/run/qm-acme/acme.json` | Parent mounted read-only so replacement inodes remain visible |

Create `/srv/qm/games/games.json` separately with the [registry schema](deployment.md#configure), operator-approved SPKI public keys and origins. The example allows `https://play.example.com`. Limit access to the registry and allow UID 65532 to read it. Mount only its parent at `/run/qm-games:ro`. No application signing key belongs here.

## 3. Configure issuance independently of QM health

**Existing proxy.** Merge the relevant individual keys from [the static example](../deploy/traefik-static.example.yml) into the existing configuration. Reuse the current HTTPS entry point, add a distinct UDP entry point and dedicated resolver, and keep the existing listeners, provider and other resolver settings intact. Configure the dedicated parent mount on Traefik. Use the operator's challenge settings. The DNS-01 example needs a real provider and contact address. Supply provider-specific credentials only to Traefik through its own secret mechanism. Static changes require a planned proxy restart.

Install [the dynamic file template](../deploy/traefik-routes.yml) in the proxy's watched file-provider directory. It uses Traefik's Go template `env` function. Set **all eight** variables shown under `environment` in [edge.yml](../deploy/edge.yml) on Traefik, or substitute their values in the file. The HTTPS router requests the certificate even before QM has started. Its dedicated strict SNI option refuses a fallback certificate for an unknown name. Its service points at QM's private TCP listener. The UDP router alone cannot trigger issuance. If `WT_NAME` differs from `API_NAME`, the template requests it as an explicit SAN. Both DNS names must be authorized by the issuer. An alternative is an independently managed PEM pair for QM.

**New isolated proxy.** [edge.yml](../deploy/edge.yml) is an optional complete example for a new instance with file provider only. Set `ACME_EMAIL` and `DNS_PROVIDER` in that stack. Keep DNS credentials on the edge service only. Use the provider's file-based secret option when available. For example, in a private Compose override, replace `PROVIDER_TOKEN_FILE` with the provider's supported setting and limit the mounted directory to that token. If the provider requires an inline value, restrict access to the container runtime, inspection output and logs.

```yaml
services:
  edge:
    volumes:
      - /private/traefik/dns:/run/dns:ro
    environment:
      PROVIDER_TOKEN_FILE: /run/dns/token
```

The example publishes on loopback by default. Select real ingress interfaces in `EDGE_TCP_HOST` and `EDGE_UDP_HOST` for external service. Do not run a second proxy on an occupied socket. For an existing Docker provider, [traefik.yml](../deploy/traefik.yml) also contains explicit HTTP and UDP router and service labels in interpolated list form. They are disabled by default. Use `USE_LABELS=true` only for a single shared hostname when replacing the file routes, with the proxy already watching the network. Keep the independent file routes for initial provisioning. Avoid duplicate UDP routers. The file-provider setup requires no Docker socket.

## 4. Start the QM stack

[Load the local image](deployment.md#docker-standalone-and-portainer) on the Docker host. In Portainer choose a Docker Standalone stack, paste [deploy/traefik.yml](../deploy/traefik.yml), set stack variables and disable image pulling for a local tag. Choose the shared bridge, proxy IP, hostname, resolver, paths and game origins prepared above. The separate proxy stack needs matching settings and an absolute `ROUTES_FILE` on its Docker host. Never put proxy secrets in the QM stack. A split deployment uses [deploy/split.yml](../deploy/split.yml) instead, forwards TCP to the selected proxy and UDP to the QM Docker host, and uses a read-only PEM directory.

For the equivalent Compose flow, use a private interpolation file with the deployment values below. Use the edge command only for a **new** proxy with the private override from step 3. Preflight as the configured runtime user. The image entrypoint is `/qm`.

```sh
docker compose -p qm-edge --env-file /private/traefik/edge.env -f deploy/edge.yml -f /private/traefik/dns.yml up -d
docker compose -p qm --env-file /etc/qm/qm.env -f deploy/traefik.yml config -q
docker compose -p qm --env-file /etc/qm/qm.env -f deploy/traefik.yml run --rm --no-deps qm check-config
docker compose -p qm --env-file /etc/qm/qm.env -f deploy/traefik.yml up -d --pull never
cid=$(docker compose -p qm --env-file /etc/qm/qm.env -f deploy/traefik.yml ps -q qm)
docker exec "$cid" /qm check-config
docker exec "$cid" /qm status --json
docker exec -it "$cid" /qm tui
```

A preflight that reports **waiting for first issuance** exits nonzero. An absent file in a readable parent, empty file, empty object or selected resolver with no certificates is pending. Starting QM in this state is supported. Permission, malformed input, wrong resolver and selection errors require correction before startup. Rerun the same preflight after issuance to verify actual file access. Check host ownership with `stat` on the dedicated directory and file. Never dump the store or rendered environment.

In proxy mode `/ready` remains available while QM waits. Authenticated HTTPS fallback works as soon as the proxy has a trusted API certificate. Before the proxy itself has a usable certificate, external HTTPS clients must wait too. In direct mode `/ready` returns 503 and both TLS listeners refuse new handshakes until a valid certificate loads. QM never generates a temporary certificate. Check `/certificate` on loopback, the [viewer and reload diagnostics](deployment.md#local-operations), DNS, the HTTPS router, challenge success, the allowlisted hop and UDP reachability. A new certificate is picked up automatically. No exporter or copy step is involved.

## Deployment variables

The [full generated process example](../deploy/traefik.env.example) and [variable table](environment.md) include the proxy allowlist, registry, origins, timers, quotas and logging. The following subset shows the effective settings for the example above.

```dotenv
QM_PROXY=true
QM_TRUSTED_CIDRS=172.29.47.2/32
QM_HTTP_BIND=0.0.0.0:8080
QM_QUIC_BIND=0.0.0.0:8443
QM_HTTPS_URL=https://qm.example.com
QM_WT_URL=https://qm.example.com:8443/v1/transport
QM_ORIGINS=https://play.example.com
QM_GAMES_JSON_FILE=/run/qm-games/games.json
QM_TLS_SOURCE=traefik_acme
QM_TRAEFIK_ACME_FILE=/run/qm-acme/acme.json
QM_TRAEFIK_RESOLVER=qm
QM_TRAEFIK_DOMAIN=qm.example.com
QM_TLS_RELOAD_INTERVAL_S=30
```

Compose and Portainer use the following **interpolation** variables. The manifest maps only supported `QM_*` settings into the QM process. An explicit process setting overrides its interpolated default. For example, setting `QM_HTTP_BIND` requires updating `HTTP_TARGET` to match. Avoid importing the default process example when changing interpolation variables. It would pin the original addresses. The manifests accept file paths only for the registry and TLS material. An empty file setting falls back to the stack default. For PEM choose a stack without the ACME mount. No listener setting defines a public URL. The SDK discovers the advertised transport endpoint from `/v1/info`.

| Stack variable | Default | Type and constraint |
| --- | --- | --- |
| `EDGE_NETWORK`, `EDGE_IP` | qm-edge, 172.29.47.2 | External bridge name and available static proxy IPv4 address in its subnet. QM trusts this /32 by default. |
| `BACKEND_HOST` | qm-backend | Unique network alias |
| `API_NAME`, `WT_NAME` | qm.example.com | Public DNS names without scheme, port or path |
| `API_SUFFIX`, `WT_PORT` | empty, 8443 | Empty or colon plus nondefault API port, public UDP port 1–65535. For UDP 443 explicitly set the canonical `QM_WT_URL`. |
| `HTTP_TARGET`, `QUIC_TARGET` | 8080, 8443 | Private QM TCP and UDP ports 1024–65535 |
| `HTTPS_ENTRY`, `UDP_ENTRY` | secure, relay | Distinct static entry point names |
| `RESOLVER`, `ROUTE` | qm, qm | Case-sensitive resolver ID and optional Docker label router/service ID. Use simple names with letters, digits, dash or underscore. |
| `USE_LABELS` | false | Boolean. Enable only with an existing Docker provider. |
| `REGISTRY_DIR`, `PEM_DIR` | /srv/qm/games, /srv/qm/tls | Absolute host directories. PEM mount applies to split only. |
| `STORE_HOST_DIR`, `STORE_NAME` | /srv/qm/acme, acme.json | Absolute dedicated host directory and plain filename |
| `EDGE_STORE_DIR`, `READER_DIR` | /data/qm, /run/qm-acme | Absolute mount paths in the respective containers |
| `EDGE_IMAGE`, `ROUTES_FILE` | traefik:v3.7.15, ./traefik-routes.yml | Proxy image and host path relative to edge.yml or absolute |
| `EDGE_TCP_HOST`, `EDGE_UDP_HOST` | 127.0.0.1 | Proxy host bind IPs, loopback for safe initial setup |
| `EDGE_TCP_PORT`, `EDGE_UDP_PORT` | 443, 8443 | Proxy host ports 1–65535 |
| `EDGE_TCP_TARGET`, `EDGE_UDP_TARGET` | 10443, 18443 | Private proxy listeners 1024–65535 |
| `EDGE_WRITE_TIMEOUT`, `UDP_TIMEOUT` | 60s, 60s | Positive Traefik durations with units |
| `EDGE_CPUS`, `EDGE_MEMORY` | 2, 256m | Positive CPU quota and Docker memory limit |
| `ACME_EMAIL`, `DNS_PROVIDER` | required on edge.yml | Issuer contact email and provider identifier, supplied only to the proxy |

Stack inputs override manifest defaults. Redeploy the affected containers for these changes. See [shared image, resource and publication settings](deployment.md#docker-standalone-and-portainer). For a second layout use the following interpolation values on the applicable stacks. Provision the corresponding bridge and update the DNS, firewall, forwarding and game origins for that layout. These values are examples for a separate installation.

```dotenv
EDGE_NETWORK=alternate_net
EDGE_IP=172.29.52.9
BACKEND_HOST=blue-service
API_NAME=different.test
API_SUFFIX=:12443
WT_NAME=different.test
WT_PORT=16443
HTTPS_ENTRY=blueapi
UDP_ENTRY=blueudp
RESOLVER=bluecert
ROUTE=blue
EDGE_TCP_PORT=12443
EDGE_TCP_TARGET=13443
EDGE_UDP_PORT=16443
EDGE_UDP_TARGET=19443
HTTP_TARGET=14080
QUIC_TARGET=15443
QM_HEALTH_PORT=19090
STORE_HOST_DIR=/srv/alternate
EDGE_STORE_DIR=/output
READER_DIR=/input
STORE_NAME=renewals.json
```

These advertise `https://different.test:12443` and `https://different.test:16443/v1/transport`. For split mode set `QUIC_PORT=16443` and choose `QUIC_HOST` on the QM host. For standalone also set `HTTP_PORT=12443`, `HTTP_HOST`, both `QM_*_BIND` settings and both public URLs explicitly.

## Store contract

The reader targets the Traefik OSS v3 JSON file format checked against [v3.6.25](https://github.com/traefik/traefik/blob/v3.6.25/pkg/provider/acme/local_store.go) and [v3.7.15](https://github.com/traefik/traefik/blob/v3.7.15/pkg/provider/acme/local_store.go). See the [certificate record](https://github.com/traefik/traefik/blob/v3.7.15/pkg/provider/acme/provider.go), [ACME configuration](https://doc.traefik.io/traefik/reference/install-configuration/tls/certificate-resolvers/acme/) and [entry point settings](https://doc.traefik.io/traefik/reference/install-configuration/entrypoints/).

* `QM_TLS_SOURCE=traefik_acme` requires `QM_TRAEFIK_ACME_FILE` and `QM_TRAEFIK_RESOLVER`. Clear all inline and mounted PEM settings. `QM_TRAEFIK_DOMAIN` defaults to the WebTransport DNS hostname and must agree with it. The TLS source is independent of `QM_PROXY`. There is no provider fallback.
* The regular file limit is 4 MiB, with up to 64 resolver entries, 256 certificate records for the selected resolver and 100 metadata SANs per record. The reader skips `Account` and unrelated fields. It selects the exact resolver and matches the DNS name case-insensitively against `Certificates[].domain.main` or `domain.sans`. Only matching base64 PEM `certificate` and `key` pairs are decoded. No extracted file is written.
* The leaf must contain the exact relay DNS SAN and, when QM handles HTTPS, the exact API SAN too. A wildcard alone cannot select a certificate. Normal client chain verification remains necessary. Renewal overlap requires the same metadata name set and leaf DNS SANs. Prefer a currently valid chain with the latest start, then latest end. Reject ties, duplicates, ambiguous names and malformed matching records. See [reload and expiry](deployment.md#live-changes).
