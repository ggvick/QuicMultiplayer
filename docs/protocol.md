# QM wire protocol v2

[JSON Schemas](schemas.json) contains independent schema roots by type name. Extract the named schema before resolving its local references. Generate it from `qm schemas`. Bodies are UTF-8 JSON. Send `Content-Type: application/json` and omit query strings. Send credentials only in HTTPS request bodies or the authenticated TLS transport stream. In proxy mode the internal HTTP hop is plaintext and requires an isolated network. Browser requests must carry a single allowed `Origin` matching the signed grant. Server commands can omit Origin.

| Method and path | Request | Success (HTTP 200) |
| --- | --- | --- |
| GET /v2/info | none | Info, including public boot ID, URLs, audience, STUN, timing and size limits |
| POST /v2/commands | Signed | Receipt |
| POST /v2/sessions | Claim | Credentials |
| POST /v2/resume | Resume | Fresh Credentials |
| POST /v2/exchange | Exchange | Snapshot or `{"ok":true}` on leave |
| HTTP/3 CONNECT /v2/transport | first bidirectional stream | one-byte acceptance, then datagrams |

Errors have the shape `{"error":"denied"}`. Codes are `invalid` or `gap` (400), `expired` or `denied` (403), `replay`, `conflict` or `stale` (409), `too_large` (413), `full` or `limited` (429), and `unavailable` (503). Admission limits can return an empty 429. Treat non-JSON HTTP failures as errors. Retry transient failures with backoff. Refresh admission after revocation or restart.

## Backend transactions

The only command role is a locally registered game backend. Each public key is indexed by issuer and key ID. The backend pins its audience locally and reads the current boot ID at startup or before signing. Send `{"token":"<compact JWS>"}`. Only these protected header fields are accepted.

```json
{"alg":"ES256","typ":"qm-command+jwt","kid":"a"}
```

Example signed payload with illustrative values. Replace both times with current integer Unix seconds and use distinct fresh random IDs.

```json
{
  "iss":"guest","aud":"qm","boot":"<boot>","jti":"<command-id>","op":"<operation-id>",
  "iat":1800000000,"exp":1800000030,
  "command":{"action":"create_room","params":{"capacity":2}}
}
```

| Action | Signed params | Receipt |
| --- | --- | --- |
| create_room | `{"capacity":2}` | `{"room":"<opaque-id>"}` |
| invite | `{"room":"<id>","seat":0}` | `{"invite":"<one-use-invite>"}` |
| join_room | `{"room":"<id>","seat":0,"invite":"<invite>","origin":"https://play.example"}` | `{"grant":"<seat-grant>"}` |
| kick | `{"room":"<id>","seat":0}` | `{"ok":true}` |
| close_room | `{"room":"<id>"}` | `{"ok":true}` |

Room IDs and capabilities carry 192 random bits. Seats are zero-based. Room lookup always includes the issuer. A seat can have one live invitation, pending grant or player. Kick revokes all three. The backend must decide which person receives each capability. There is no anonymous signing endpoint in QM.

IDs use 1–96 ASCII letters, digits, hyphens or underscores. Command expiry is exclusive. Future issuance tolerates the configured skew. The maximum lifetime defaults to 30 seconds. Under one lock QM consumes `(iss,jti)` and checks `(iss,op)`. To retry, sign the same action and params with a new `jti` and the same `op`, supplied as the final SDK argument. Changed params conflict. Successful receipts remain cached for the larger of invite lifetime and command lifetime plus skew. A cached receipt never extends or replenishes a capability. Keep retries within that window and boot. Fail closed when the replay cache fills.

## Game client migration

QM serves only protocol v2. Both SDKs check `GET /v2/info` for `version: 2`. The previous control API, room-wide votes and peer relay probes have been removed. There is no compatibility mode.

1. Coordinate the QM, game backend and browser updates between matches. Restarting QM ends existing rooms. Build both SDKs with `npm run build`, update the backend's `@qm/server` dependency and serve the rebuilt browser module. Invalidate any cached v1 bundle.
2. Keep the API origin, ports, keys and game policies. Change explicit `QM_WT_URL` settings to end in `/v2/transport`. Update any path-specific proxy rules or probes to use `/v2/`. The supplied Compose and Traefik templates already use the new path.
3. Custom clients should use the endpoints in the table above. Command signatures, grant and resume request bodies are unchanged. Send both generations from the latest snapshot for inputs and transport controls. Use the server challenge and confirmation flow below.
4. Keep one `QMClient` per player and HTTPS available throughout play. Existing connect, send, event, resume and leave calls still work. Remove game logic that waits for matching paths, resets input counters on path changes or treats a path callback as a match restart.
5. `onPath(path, membershipGeneration, transportGeneration)` reports local state on changes to either generation. Read `activePath`, `membershipGeneration` and `pathGeneration` on the instance. Never compare transport generations between players. Optional `setQuicEnabled(false)` restricts this player's relay to HTTPS. Pass `true` to retry immediately when eligible. Direct play still follows the game's policy.

## Players and cursors

Exchange `{"grant":"<seat-grant>"}` once. Treat `session` and `resume` as opaque bearer secrets. `expires` uses Unix milliseconds. Resume with `{"resume":"<resume>"}` before session expiry and within the inactivity grace period. Rotation revokes the old secrets, ticket and link. It retains the event queue and restarts that seat on HTTPS. The returned `accepted` and `input_seq` initialize the sender. Keep any higher local sequence, including inputs sent directly. A lost grant or resume response may require backend re-admission. Leave explicitly with `{"session":"<session>","leave":true}`.

Fetch the first snapshot with `{"session":"<session>","generation":0}`. Echo both returned generations on further exchanges. For example, a player on HTTPS might send

```json
{
  "session":"<session>","generation":3,"transport_generation":1,"ack":0,
  "input":{"seq":12,"data":{"x":4}},
  "events":[{"seq":1,"data":{"ready":true}}]
}
```

| Snapshot data | Meaning |
| --- | --- |
| `generation`, `members`, `sources` | Membership revision, occupied seats and each seat's join or resume revision. Join, resume, leave, kick, expiry and overflow change membership. Pending inputs and RTC signaling from the old membership expire. Other players keep established relay links. |
| `path`, `transport_generation` | The receiving player's path and local revision. Path commits, cancellations, fallback and resume advance this revision. Attaching a candidate alone preserves pending inputs, SDP and event queues. |
| `direct_allowed` | Both seats are eligible to negotiate RTC. The SDK tries direct once per eligible membership. |
| `accepted` | Highest contiguous event sequence QM accepted from this player. |
| `events`, `inputs` | Reliable deliveries and latest pending HTTPS inputs, including inputs queued just before an upgrade. |

* Use one outstanding `{"session":"<session>","generation":3,"transport_generation":1,"ack":1,"wait":true}` for bounded long polling. Send concurrently on separate requests. A change wakes the poll. A timeout returns a snapshot. Keep poll, leave, ticket, signal and readiness controls separate from each other and from gameplay batches.
* Events always use HTTPS. Start sequence numbers at 1. Repeat unacknowledged events. Duplicates are ignored and gaps rejected. Each recipient has an increasing `cursor`. Deliver in order once per cursor, then set `ack` to the last processed cursor. Delivery is at least once until acknowledged. Use application idempotency keys for effects that must survive browser crashes. An overflowing recipient is removed. A later join has no historical replay.
* Inputs are replaceable, increasing safe integers starting at 1. Use a single counter and one received high water mark per sender across **all** paths. Reset a sender's watermark only when its `sources` value changes. The serialized input object including sequence is limited to `frame_bytes - 128` bytes. Events, acknowledgments and reliable cursors survive both generation changes. Ignore obsolete path metadata, signals and inputs even when processing reliable data in a delayed response.
* There is no sender or destination choice on uplink. QM derives the sender, room and recipients from authentication. The sender never receives its own gameplay. All game data is untrusted. Validate it before use.

## Independent relays

| Ingress | HTTPS recipient | QUIC recipient |
| --- | --- | --- |
| HTTPS batch on an HTTPS seat | Replace that sender's queued input and wake the recipient | Send an authenticated server datagram immediately |
| QUIC input on an active link | Replace that sender's queued input and wake the recipient | Send a separate datagram on the recipient's link |

The same routing rules apply to every other occupied seat, including larger rooms. Each send spends the game's and service's bandwidth budgets. There is one pending HTTPS input per sender and recipient. QUIC uses bounded datagram queues. A lost input or an input racing a transition can be superseded or dropped. Use events for effects requiring delivery.

1. While on HTTPS, request `ticket:true` on exchange. Open the advertised WebTransport URL with unreliable datagrams enabled. On the first bidirectional stream write a two-byte big-endian length and the UTF-8 ticket (maximum 256 bytes). Require ASCII `1` before sending datagrams. The single-use ticket binds the connection to the authenticated seat and Origin. A new ticket supersedes an unused ticket.
2. Send a fresh probe to QM. Only its authenticated connection gets the echo. The following example shows one message per line, first the request and then the response.

```json
{"kind":"probe","generation":3,"transport_generation":1,"nonce":"a-unique-nonce"}
{"kind":"echo","generation":3,"transport_generation":1,"nonce":"a-unique-nonce","challenge":"<random-challenge>"}
```

3. Match the nonce and both generations. The latest challenge is single-use, specific to this link and valid for `probe_ms`. Return it over HTTPS before the candidate deadline (`transition_ms`).

```json
{"session":"<session>","generation":3,"transport_generation":1,"ready":"quic","proof":"<random-challenge>"}
```

4. Wait for a snapshot confirming `quic`. Use the newly returned local transport generation for subsequent datagrams. For example, the sender may use generation 2 while another player uses generation 7. QM stamps each downlink with the **recipient's** transport generation and supplies `from` and `member`. Reject mismatched membership or transport generations and non-increasing sequences.

```json
{"kind":"input","generation":3,"transport_generation":2,"input":{"seq":13,"data":{"x":5}}}
{"kind":"input","generation":3,"transport_generation":7,"from":0,"member":"<member>","input":{"seq":13,"data":{"x":5}}}
```

5. Continue probing at `heartbeat_ms` on the active link. Match each server echo and confirm its challenge by **datagram** using `{"kind":"echo","generation":3,"transport_generation":2,"challenge":"<random-challenge>"}`. Only valid confirmations extend the server heartbeat deadline. After two probe intervals without a confirmed round trip, connection closure or an HTTPS `ready:"https"` request, QM returns that seat to HTTPS. Other relay users keep their paths and generations. The SDK retries failed QUIC attempts after `relay_retry_ms`.
6. Keep authenticated HTTPS exchanges going. Datagram traffic alone cannot renew a session. Old links, expired credentials, mismatched controls and stale packets cannot reactivate a transport.

## Direct WebRTC and policies

| Game policy | Selection |
| --- | --- |
| `direct_first` | Prefer coordinated RTC once both seats qualify. Probe QUIC and WebRTC concurrently when both are eligible. Keep playing over HTTPS until a path is confirmed. A solo player can already use QUIC. Keep an existing relay while negotiating direct. After direct failure use individual relays. |
| `relay_first` | Try each relay independently. Permit RTC for two seats after both have failed to establish or maintain QUIC. A working QUIC seat can keep playing with an HTTPS seat. |
| `private` | Allow QUIC and HTTPS. Reject RTC signaling and direct readiness. |
| `https` | Only HTTPS. Reject relay tickets and RTC. |

The server includes each queued RTC offer or answer once. In a direct-first room a QUIC upgrade can overtake that response. The browser SDK accepts just the signal from the immediately preceding HTTPS transport generation if the membership is unchanged, both snapshots permit direct play, and the peer connection is still open for negotiation. It discards old inputs and route metadata. A membership change invalidates pending signals.

RTC requires a capacity of two and two occupied seats. Seat 0 creates `qm-input` with `ordered:false,maxRetransmits:0`. Send `signal:{"type":"offer","sdp":"<local SDP>"}` on HTTPS exchange. Seat 1 sends the answer. Gather ICE candidates up to the probe timeout. There is no TURN. Both peers send `{"kind":"probe","generation":3,"nonce":"<uuid>"}` and echo the other's nonce with `kind:"echo"`. Direct packets use the room generation and the current channel identity. Derive the sender from the channel.

After a round trip each player submits `ready:"direct"` over HTTPS with its own current generations. Two unexpired votes within `transition_ms` commit both seats to direct and advance both transport generations. Direct inputs use `{"kind":"input","generation":3,"input":{"seq":14,"data":{"x":6}}}`. Continue the channel heartbeat. A direct failure requests `ready:"https"` and ends direct play for the pair. A membership change also invalidates the pair. The participants then negotiate independently.

## Browser diagnostics

The SDK prefers `datagrams.createWritable()` and supports `datagrams.writable`. It requests receive and send limits of 16 and 3 datagrams when available. Backpressure leaves two bounded control slots. Closing a candidate cancels reads, aborts writes and releases stream locks. `lastDatagramError` can report `Reliable only`, `No readable`, `No writable`, `Reader init` or `Writer init`. It resets on the next QUIC attempt or fresh connection.

A transport failure emits `transport-failed`. Exchange can report a fixed `failure` code alone or with HTTPS fallback. SDK latency measures non-poll HTTPS requests, server QUIC echoes or direct peer echoes. Optional `sample` carries unsigned integer `rtt_ms`, `sent`, `lost` and RTC application counters `peer_rx_bytes`, `peer_tx_bytes`. Loss cannot exceed sent. Client reports only inform diagnostics. See [operator metrics](deployment.md) for units.

Network failures during polling or gameplay exchange emit `qm-unreachable` and trigger bounded backoff. Restored reachability emits `online`. Rejected credentials emit `expired`. No reliable acknowledgments or coordinated transitions are possible during a complete QM outage.
