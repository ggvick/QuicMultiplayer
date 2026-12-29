# QM wire protocol v1

[JSON Schemas](schemas.json) contains independent schema roots by type name. Extract the named schema before resolving its local references. Generate it from `qm schemas`. Bodies are UTF-8 JSON. Send `Content-Type: application/json` and omit query strings. Send credentials only in HTTPS request bodies or the authenticated TLS transport stream. In proxy mode the internal HTTP hop is plaintext and requires an isolated network. Browser requests must carry a single allowed `Origin` matching the signed grant. Server commands can omit Origin.

| Method and path | Request | Success (HTTP 200) |
| --- | --- | --- |
| GET /v1/info | none | Info, including public boot ID, URLs, audience, STUN, timing and size limits |
| POST /v1/commands | Signed | Receipt |
| POST /v1/sessions | Claim | Credentials |
| POST /v1/resume | Resume | Fresh Credentials |
| POST /v1/exchange | Exchange | Snapshot or `{"ok":true}` on leave |
| HTTP/3 CONNECT /v1/transport | first bidirectional stream | one-byte acceptance, then datagrams |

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

## Players and cursors

Exchange `{"grant":"<seat-grant>"}` once. Treat `session` and `resume` as opaque bearer secrets. `expires` uses Unix milliseconds. Resume with `{"resume":"<resume>"}` before session expiry and within the inactivity grace period. Rotation revokes both previous secrets and the previous relay link, retains the queue and resets negotiation. The returned `accepted` and `input_seq` initialize the sender. A lost grant or resume response may require backend re-admission. An explicit leave uses `{"session":"<session>","leave":true}`.

Fetch the first snapshot with `{"session":"<session>","generation":0}`. For example, when the snapshot gives generation 3, send a batch with

```json
{
  "session":"<session>","generation":3,"ack":0,
  "input":{"seq":12,"data":{"x":4}},
  "events":[{"seq":1,"data":{"ready":true}}]
}
```

* `members` lists seat numbers. The map `sources` gives the generation in which each seat joined or resumed. Retain each sender’s input high water mark across path changes until that value changes. `accepted` acknowledges the highest contiguous event sequence sent by this player. Start at 1. Retain unacknowledged events and repeat them on HTTPS. Duplicates are ignored and gaps rejected. A sender receives no copy of its own event.
* Each recipient has a separate increasing `cursor`. Deliver `events` in order once per cursor, then set `ack` to the last processed cursor. Delivery is at least once until acknowledged. The SDK suppresses duplicates in a running instance. Persist application idempotency keys if effects must survive a browser crash. An overflowing recipient is removed. Disconnected or late joiners have no historical replay.
* Use one outstanding `{"session":"<session>","generation":3,"ack":1,"wait":true}` for bounded long polling. Send concurrently on separate requests. A change wakes the poll. A timeout returns a snapshot. Do not combine poll, leave, ticket, signal or readiness controls with each other or with a batch.
* Inputs are replaceable, monotone safe integers per sender, with no retransmission. Only the latest undelivered input per sender is kept for HTTPS. Events always use HTTPS and span generations. Old generation inputs, signals and votes are ignored or rejected. Process reliable cursors even when a delayed response has obsolete path metadata.
* SDK callbacks receive trusted seat metadata and **untrusted** game data. Validate that data before use. Latency samples are request RTT on HTTPS sends and probe RTT to the last responding peer on a fast path. Long-poll wait time is excluded.

## Direct and relay negotiation

The browser SDK requests unreliable transport. After ticket authentication, it uses the default reader on `datagrams.readable` and prefers `datagrams.createWritable()`, with `datagrams.writable` on older implementations. Peers can use different interfaces. The SDK requests receive and send queue limits of 16 and 3 datagrams when supported. Backpressure stops new input writes while allowing two bounded control slots for probes and echoes. Closing a candidate cancels pending reads, aborts pending writes and releases its stream locks.

Read `client.lastDatagramError` on `transport-failed` for a sanitized setup reason. Values are `Reliable only`, `No readable`, `No writable`, `Reader init` or `Writer init`. It is undefined before setup fails and resets on the next QUIC attempt or fresh connection. No browser exception text is exposed.

HTTPS works immediately. Membership changes or resume move the room to a new HTTPS generation. Two-seat `direct_first` tries RTC then QUIC. `relay_first` reverses the order. `private` permits QUIC and HTTPS only. `https` stays on HTTPS. Larger rooms skip RTC. While negotiating, continue regular HTTPS traffic.

1. Seat 0 creates `qm-input` with `ordered:false,maxRetransmits:0`. It posts `signal:{"type":"offer","sdp":"<local SDP>"}` on exchange. Seat 1 responds with an answer. The browser collects candidates up to its probe timeout. There is no TURN. Both peers probe the channel and echo nonces.
2. For relay, request `ticket:true` through exchange. Connect to the advertised WebTransport URL. On the first bidirectional stream write a two-byte big-endian length followed by the UTF-8 one-use ticket (maximum 256 bytes). Require ASCII `1` from QM before using datagrams. The session is bound to its existing seat and Origin. New tickets supersede unused ones. Attaching a relay link restarts that seat's probe and vote state within the current generation. It leaves queued HTTPS inputs, signaling and reliable events intact.
3. Send `{"kind":"probe","generation":3,"nonce":"<uuid>"}`. Each receiving peer returns `{"kind":"echo","generation":3,"nonce":"<same-uuid>"}`. QM routes echoes only to the probing player. QM verifies each relay client's round trip through every other seat. Echoing one's own probe cannot qualify. Direct readiness relies on both peers' reports.
4. Submit `ready:"quic"` or `ready:"direct"` with the current session and generation. A unanimous live vote increments generation and selects the path. Use the **new** generation for `{"kind":"input","generation":4,"input":{"seq":13,"data":{"x":5}}}`. QM supplies `from` and `member` on relay inputs and `from` on probes. RTC derives the sender from the channel. There is no destination parameter.
5. Heartbeat loss or closure returns the room to HTTPS via `ready:"https"` or server detach. The SDK can continue to the next candidate. A transport failure emits `transport-failed`. API network failures emit `qm-unreachable` and trigger bounded backoff. Restored reachability emits `online`. Rejected credentials emit `expired`. The SDK cannot coordinate a transition or acknowledge reliable events during a complete QM outage.
