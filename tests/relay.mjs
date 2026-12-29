import { spawn } from 'node:child_process'
import { createInterface } from 'node:readline'
import { readFileSync } from 'node:fs'
import { QMServer } from '@qm/server'
import assert from 'node:assert/strict'
export const origin = 'https://localhost:9443'
export const url = process.env.TEST_URL ?? 'https://localhost:18443'
export const api = (game, kid = 'a') =>
  new QMServer({
    url,
    game,
    kid,
    privatePem: readFileSync('.local/dev/' + game + '-' + kid + '.pem', 'utf8'),
    audience: 'qm',
  })
export async function post(route, data) {
  return fetch(url + '/v2/' + route, {
    method: 'POST',
    headers: { origin, 'content-type': 'application/json' },
    body: JSON.stringify(data),
    signal: AbortSignal.timeout(6000),
  })
}
export async function enter(sdk, room, seat) {
  const { invite } = await sdk.invite(room, seat)
  const { grant } = await sdk.joinRoom(room, seat, invite, origin)
  const r = await post('sessions', { grant })
  assert.equal(r.status, 200)
  return (await r.json()).session
}
export async function exercise(during = async () => {}) {
  const sdk = api('club')
  const { room } = await sdk.createRoom(2)
  const seats = await Promise.all([0, 1].map((s) => enter(sdk, room, s)))
  const exchange = async (session, fields = {}) => {
    const r = await post('exchange', { session, ...fields })
    assert.equal(r.status, 200)
    return r.json()
  }
  const snapshots = await Promise.all(seats.map((s) => exchange(s)))
  const { generation } = snapshots[0]
  const control = (i) => ({ generation, transport_generation: snapshots[i].transport_generation })
  const { transport, poll_ms } = await (await fetch(url + '/v2/info')).json()
  if (process.env.TEST_URL) {
    const start = performance.now()
    await exchange(seats[0], { ...control(0), wait: true })
    assert.ok(performance.now() - start >= poll_ms - 30, 'long poll returned early')
  }
  const candidates = await Promise.all(
    seats.map((s, i) => exchange(s, { ...control(i), ticket: true })),
  )
  const child = spawn(
    process.env.DRIVER ?? 'target/debug/examples/relay_check',
    [transport, process.env.NODE_EXTRA_CA_CERTS],
    { stdio: ['pipe', 'pipe', 'inherit'] },
  )
  const output = createInterface({ input: child.stdout })[Symbol.asyncIterator]()
  async function send(value, expected) {
    child.stdin.write(value + '\n')
    assert.equal((await output.next()).value, expected)
  }
  try {
    child.stdin.write(
      JSON.stringify({
        tickets: candidates.map((s) => s.ticket),
        generation,
        transports: candidates.map((s) => s.transport_generation),
      }) + '\n',
    )
    const proofs = JSON.parse((await output.next()).value)
    for (const [i, s] of seats.entries()) {
      snapshots[i] = await exchange(s, { ...control(i), ready: 'quic', proof: proofs[i] })
      assert.equal(snapshots[i].path, 'quic')
      assert.equal(snapshots[i].generation, generation)
      if (!i) assert.equal((await exchange(seats[1])).path, 'https')
    }
    const inputs = () =>
      send(JSON.stringify(snapshots.map((s) => s.transport_generation)), 'delivered')
    await inputs()
    await during(inputs, seats)
    // A waiting poll and parallel reliable batch must survive the reverse proxy.
    const poll = exchange(seats[1], { ...control(1), wait: true })
    await new Promise((r) => setTimeout(r, 300))
    await exchange(seats[0], { ...control(0), events: [{ seq: 1, data: 1 }] })
    assert.equal((await poll).events[0].cursor, 1)
    console.log(
      'Two authenticated QUIC clients, independent probes, bidirectional input and HTTPS poll passed',
    )
  } finally {
    child.stdin.end()
    child.kill()
    await sdk.closeRoom(room)
  }
}
if (process.argv[1].endsWith('/relay.mjs')) await exercise()
