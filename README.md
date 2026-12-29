# QuicMultiplayer 0.1

QM is one Rust process for private, short-lived multiplayer rooms. It makes online game matchmaking easy for developers. Developers decide who may join on their own backend. A browser needs only a one-use seat grant. No accounts, database or room volume are required.

| Component | Responsibility |
| --- | --- |
| [qm-core](crates/qm-core/src/lib.rs) | Room transactions, quotas, grants, replay protection and per-seat routing |
| [qm-protocol](crates/qm-protocol/src/lib.rs) | v2 control and relay messages, error codes, schemas and sequence vectors |
| [qm-server](crates/qm-server/src/main.rs) | Axum API, rustls TLS, wtransport HTTP/3, configuration and lifecycle |
| [@qm/server](sdk/server/src/index.ts) | Node-only ES256 signing SDK |
| [@qm/browser](sdk/browser/src/index.ts) | Dependency-free browser module, path negotiation, input and event delivery |

Each player can use QUIC or HTTPS in the same room. QM forwards gameplay inputs over the recipient's selected relay. Two-player WebRTC still requires both peers. Reliable events and session control stay on HTTPS. **QM requires protocol v2 for both SDKs.** See [game client migration](docs/protocol.md#game-client-migration) before upgrading.

## Before deploying

* Keep the demo and its disposable keys on a development machine. The demo issues guest seats without account checks.
* Use [the production checklist](docs/deployment.md#production-checklist) to configure a trusted certificate, independent signing keys, allowed origins and network access. The supplied stacks read keys from files. Keep production secrets outside the checkout.
* Native listeners and Docker host publications default to loopback. The API publishes discovery settings including the audience and STUN addresses. Use public identifiers only.
* Choose `private` or `https` if players must never negotiate peer addresses. Both `direct_first` and `relay_first` permit WebRTC for two-seat rooms.

## Quick start on Linux

Use stable Rust, Node 24, npm and OpenSSL. Run from the repository root. Generate the disposable fixture once. It creates two independent key sets, a club pass and a self-signed certificate valid for ten days in the ignored directory `.local/dev`. Move that directory aside to regenerate.

```sh
npm ci --ignore-scripts
npm run build
node scripts/local.mjs
cargo build --locked
source scripts/env.sh
target/debug/qm check-config
target/debug/qm
```

In a second terminal run the example backend.

```sh
NODE_EXTRA_CA_CERTS="$PWD/.local/dev/chain.pem" npm run demo
```

Open [the local demo](https://localhost:9443) in two windows. For this disposable certificate only, visit [API info](https://localhost:8443/v2/info) and the demo in each profile and accept the local certificate if the browser allows it. The demo also pins the local QUIC certificate. For unattended checks use the browser suite below. For devices use [the trusted HTTPS procedure](docs/testing.md).

* Choose Guest in both windows. Move the pointer and send events. Drop path closes the actual fast transport. Dropping direct returns both players to relay negotiation. Dropping QUIC affects only that player and triggers an automatic retry. Uncheck **Allow QUIC** in one window to keep that player on HTTPS during relay play.
* Choose Club in four windows and enter the pass from `.local/dev/pass` privately. This game requires a shared demo pass and never negotiates peer addresses. Each group of four admissions uses a new room. Restart the demo backend to reset a partial group.

## Local image

With a Docker daemon on the same host, run the following in a fresh shell after generating the fixture. These commands replace the native service, which must have released port 8443.

```sh
docker build -t quicmultiplayer:local .
docker compose up -d --no-build --pull never --wait
docker compose exec qm /qm healthcheck
NODE_EXTRA_CA_CERTS="$PWD/.local/dev/chain.pem" npm run demo
```

Stop the demo with Ctrl+C and run `docker compose down`. If the Docker daemon is remote, use the native quick start for interactive play. [Deployment](docs/deployment.md) covers loading the image on another host, proxy mode, Portainer and read-only secret mounts.

## Operations

The [deployment guide](docs/deployment.md) covers standalone HTTPS, a split proxy and [Traefik with automatic renewal](docs/traefik.md). The same image supports all three. PEM is the default. **An ACME mount gives QM read access to every key in the file, including the account key. Use a separate resolver, account and directory exclusively for QM.**

With local Compose running, inspect the service without a shell.

```sh
cid=$(docker compose ps -q qm)
docker exec -it "$cid" /qm tui
docker exec "$cid" /qm status --json
```

## Integration

The SDKs are private npm workspaces. Run `npm run build` at the root and use these imports from a workspace or bundler that resolves the built packages. For a plain browser, serve `sdk/browser/dist/index.js` as an ES module as in [the demo](examples/demo.mjs). Set `url` to the canonical HTTPS API origin, for example `https://qm.example.com:8443`, without a trailing slash, path or query.

Keep the backend's PKCS#8 key in its own secret store. Register only its public key with QM. Check each user's eligibility on the backend before calling `joinRoom`. Never forward untrusted command parameters to a signer.

```ts
import { QMServer } from '@qm/server'

const service = new QMServer({url, audience: 'qm', game: 'guest', kid: 'a', privatePem})
const {room} = await service.createRoom(2)
const {invite} = await service.invite(room, 0)
const {grant} = await service.joinRoom(room, 0, invite, 'https://play.example')
// Return only the grant to the admitted browser. Repeat with seat 1 for its peer.
// Later, use service.kick(room, 0) or service.closeRoom(room).
```

```ts
import { QMClient } from '@qm/browser'

const client = new QMClient(url, {
  onPath: (path, membership, transport) => displayPath(path, membership, transport),
  onLatency: (ms, path) => displaySample(path, ms),
  onStatus: state => displayStatus(state),
  onInput: (seat, data, sequence) => applyInput(seat, data, sequence),
  onEvent: (seat, data, cursor) => applyEvent(seat, data, cursor)
})
await client.connect(grant)
client.sendInput({x: 7, y: 3})
client.sendEvent({ready: true})
// Optional access to the relay preference during a match
// client.setQuicEnabled(false)
// client.setQuicEnabled(true)
// During reconnect grace, await client.resume() to rotate credentials.
// On explicit departure, await client.disconnect().
```

## Verification

Stop the quick start first. With the same fixture and dependencies, run `npx playwright install chromium firefox` and `tests/native.sh`. Run `tests/smoke.sh` after the image build for two real clients in an isolated Docker network. See [testing](docs/testing.md) and [contribution instructions](CONTRIBUTING.md).

[Wire protocol](docs/protocol.md) · [JSON schemas](docs/schemas.json) · [Environment](docs/environment.md) · [Threat model](docs/threat-model.md) · [Report a vulnerability](SECURITY.md)

## License

QuicMultiplayer is licensed under the [MIT License](LICENSE).
