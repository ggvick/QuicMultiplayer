# Verification and browser matrix

Use a clean, full Git checkout on Linux x86-64 with current stable Rust, Git, curl, GNU tar, OpenSSL, Node 24, npm, Python 3.11+ with cryptography, util-linux, Docker Engine with BuildKit, Compose v2 or later and Playwright host libraries. Run from the root in a clean shell without production settings or credentials. The scripts use disposable keys and the local Docker daemon. Review code before running it on any host with Docker access.

```sh
scripts/audit.sh
cargo fmt --all -- --check
cargo build --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
npm ci --ignore-scripts
npm run typecheck
npm run config -- --check
node scripts/local.mjs
npx playwright install chromium firefox
tests/native.sh
tests/rotation.sh
python3 tests/compose.py
docker compose config -q
docker compose -f deploy/portainer.yml config -q
docker build -t quicmultiplayer:local .
tests/smoke.sh
tests/build-driver.sh
python3 tests/topologies.py
```

`scripts/audit.sh` downloads checksum-pinned Gitleaks and cargo-audit binaries into a temporary directory. It rejects tracked files covered by the repository's ignore rules, scans local Git history, staged changes and the current publishable tree, and checks Cargo and npm dependencies. The scanners run locally. The npm audit contacts the package registry with dependency metadata. Treat any finding as a release blocker until reviewed. Manual review is still needed for personal information, custom credentials and files omitted by ignore rules.

Skip fixture generation if a valid disposable fixture already exists. The native suite needs free loopback ports 8443 TCP/UDP, 9080 TCP, 9443 TCP, 18443 TCP/UDP, 18444 UDP and 19080 TCP. It starts the real binary and demo, runs the TypeScript tests, then opens independent Chromium and Firefox contexts. It also stops and starts a separate QM instance on the same ports to verify boot and session invalidation, and checks proxy-mode forwarding headers on a trusted loopback hop. `BROWSERS=0 tests/native.sh` runs only the non-browser portion.

The browser suite uses real Chromium and Firefox connections, independent contexts and fresh rooms. For every gameplay phase it sends tagged input from **every seat to every other seat**, verifies sender attribution, increasing sequences and the expected local path, and rejects cross-room data. It also checks HTTPS event order and duplicate suppression.

* Two guest players exchange direct input, close the peer connection, replay a direct sequence on the authenticated relay and exercise QUIC on both sides. Closing just one WebTransport connection leaves its peer on QUIC. Closing both exercises HTTPS and automatic upgrades. One profile exposes the modern datagram factory and the other the legacy writer. Both release streams.
* Concurrent four-seat rooms cover all-QUIC and two QUIC plus two HTTPS players. The mixed room restores one hidden API, rotates credentials during the match and toggles that player's relay. The test delays the real resume response until the old session is revoked and checks that an event queued during rotation arrives exactly once. Tests inspect the private status counters and check that a healthy peer's transport generation stays fixed.
* Other rooms use a deliberately wrong certificate pin for one handshake or no WebTransport API. The HTTP tests verify that retired endpoints reject requests without spending credentials or executing commands. One context goes offline with a queued event and resumes delivery exactly once. An alternate disposable registry exercises `relay_first` success, direct fallback when both relays fail, and the `https` policy. Chromium also exercises demo admission, invalid club pass, event and pointer controls.
* A loopback UDP forwarder first discards real connection attempts, restores forwarding until both seats upgrade, then drops one active client's UDP traffic. The other retains its QUIC generation. No host firewall changes are needed.

The smoke test runs shell-free health and status checks on the distroless image. A disposable Node test client shares its isolated loopback network. It mounts a disposable volume with the TLS pair and registry read-only, transfers test code and signing credentials only to the client, checks health and the configured UID/read-only flags, runs two-player exchanges and races, checks successful SIGTERM drain and removes the test containers and volume. No ports are published. The client image is `node:24-bookworm-slim`. Docker access must already work through Docker or noninteractive sudo. No browser runs inside the production image. Set `TEST_IMAGE` to use another locally built QM tag for smoke and topology tests.

## Rotation and Docker integration

Run the native and rotation suites sequentially from a clean shell. The local browser contexts allow the disposable HTTPS certificate and use its explicit WebTransport pin. Separate Rust and Node clients use trusted test CA roots. None of these tests requires real operator files, ACME accounts or DNS.

* `tests/rotation.sh` creates a temporary CA, leaf keys and realistic JSON fixtures. It checks source conflicts, duplicate entries, hostname and date errors, malformed or oversized inputs, permissions under a non-root account and diagnostic redaction. The live test keeps two authenticated QUIC clients connected while independently checking presented DER on fresh, non-resumed connections through A, a broken write and B. It checks a fake account secret against the TUI, JSON and diagnostics, exercises registry key removal, game disablement, PEM mismatch recovery, initial waiting, expiry and repair, then tests a periodic rescan through a second filename. The file replacement simulates renewal.
* `tests/compose.py` renders five manifests under two clean interpolation environments. It verifies the process schema, changed HTTP/UDP targets, list labels, mounts and host publication rules. It also checks that simulated inline secrets in the parent environment never appear in the rendered manifests.
* `tests/build-driver.sh` exports a test client into the ignored .local directory. `python3 tests/topologies.py` runs two variants of each topology in disposable Docker networks. Pass `traefik`, `split` or `standalone` to target one mode. Containers use equivalent Docker options and synthetic data transferred to ephemeral volumes or container filesystems, allowing use with a remote daemon. The test checks that QM mounts are read-only and the inline TLS and registry settings are absent from container metadata. The clients exercise the Docker network internally. Split publishes only UDP and standalone publishes both protocols on ephemeral host loopback ports. Fully proxied QM publishes none.
* The full path runs real Traefik 3.7.15 with the supplied dynamic file and a pinned local Pebble ACME server. Pebble validates HTTP-01 via Docker DNS. It issues an EC chain for the shared hostname and an RSA chain with a separate relay SAN in the alternate layout. The harness checks initial waiting, file ownership, a read-only QM mount, private non-interactive JSON, a TTY dashboard, trusted HTTPS, QUIC, two games, replay, origin rejection, a timed idle poll and a poll awakened by another player. This isolates issuance from public DNS. It does not exercise a public CA, operator DNS-01 credentials, Portainer UI or Docker-provider discovery.

## Safari 26.4+ on macOS and iOS, Chromium and Firefox

Use two separate foreground devices for the two-player test and four for the club test where possible. Record actual browser version, OS, hardware, network type, time to active path, observed samples and any errors. Treat Playwright WebKit and a desktop mobile viewport as separate from Safari device evidence.

1. Use an isolated test network with an existing HTTPS hostname reachable from every device, a certificate trusted by the devices and Node, and available TCP 8443/9443 and UDP 8443. Substitute the actual test hostname and interface below. Never use localhost on a phone to address a different machine. Do not bypass certificate errors. Use a clean fixture directory on the test host.
2. Run the following in a dedicated shell with the existing TLS files. Use test-only TLS material for the example backend. The example uses a common hostname for both listeners.

```sh
npm ci --ignore-scripts
npm run build
cargo build --locked
export DEMO_ORIGIN=https://lab.example:9443 DEMO_BIND=192.0.2.10
export DEMO_API=https://lab.example:8443 DEMO_WT=https://lab.example:8443
export DEMO_CERT=/absolute/path/test-chain.pem DEMO_KEY=/absolute/path/test-key.pem
node scripts/local.mjs
export QM_HTTPS_URL="$DEMO_API" QM_WT_URL="$DEMO_WT/v2/transport"
export QM_ORIGINS="$DEMO_ORIGIN" QM_GAMES_JSON_FILE="$PWD/.local/dev/games.json"
export QM_TLS_CERT_FILE="$DEMO_CERT" QM_TLS_KEY_FILE="$DEMO_KEY"
export QM_HTTP_BIND="$DEMO_BIND:8443" QM_QUIC_BIND="$DEMO_BIND:8443"
target/debug/qm check-config
target/debug/qm &
qm_pid=$!
npm run demo
# After Ctrl+C stops the demo
kill -TERM "$qm_pid"
```

3. Open the demo origin in Safari 26.4 or newer on macOS and on iOS. Keep both foregrounded. Join Guest in each. Verify different seat numbers, move pointers or drag on the pad, and send one event each. Record when both show direct. A NAT that prevents direct connection is a fallback result, not a direct pass. Repeat on a common LAN if necessary.
4. On one device select **Drop path**. Send an event during negotiation. Confirm the other screen receives it once with the next cursor. Continue dragging. Expect HTTPS during negotiation and QUIC once probes succeed. Uncheck **Allow QUIC** on one device. Verify that this device uses HTTPS and its peer keeps QUIC. Confirm movement in both directions and send an event from each. Re-enable QUIC and check that only the changed seat upgrades. Drop its QUIC link and verify automatic recovery.
5. Choose **Resume** and verify deliveries continue without repeating earlier cursors. Select **Leave** to release a seat. Join Club on four devices using the locally generated pass. Verify all four seats receive traffic without any RTC offer. An unavailable WebTransport API or a UDP-restricted test network should stay on HTTPS. Use a pre-existing restricted network if available. Record the observed condition separately.
6. Repeat on Chromium and Firefox, including a mixed-engine pair. To test total outage stop only the disposable QM process while the demo stays up. After the current poll fails, expect `qm-unreachable`. Restart QM and confirm old sessions cannot resume. Restart the demo backend and request new seats.
7. Retain only path, timing, cursor and status summaries. Do not capture bodies, tokens, SDP or credentials. If a step is unsupported, mark it unverified and record the device/version.
