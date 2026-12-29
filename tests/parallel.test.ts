import assert from 'node:assert/strict'
import { test, type TestContext } from 'node:test'
import { setImmediate as settle } from 'node:timers/promises'
import { QMClient } from '../sdk/browser/dist/index.js'

// Exercise the real state machine. Keep both network opens pending so that
// scheduling never depends on browser or network timing.
function seat(t: TestContext, policy = 'direct_first', allowed = true) {
  const received: number[] = []
  const client = new QMClient('https://qm.test', {
    onInput: (_seat, _data, seq) => received.push(seq),
  })
  const c = client as unknown as {
    start: (auth: object) => void
    poll: () => Promise<void>
    request: () => Promise<void>
    exchange: (message: { input?: { seq: number } }) => Promise<void>
    info: object
    direct: () => Promise<void>
    quic: () => Promise<void>
    pc?: object
    signal: () => Promise<void>
    rtc?: object
    relay?: object
    consume: (snapshot: object) => void
    failed: (path: string) => void
    negotiate: () => void
    tick: () => void
  }
  const starts: string[] = [],
    https: number[] = []
  let signals = 0
  let rejectOpen!: (e: Error) => void
  c.info = {
    heartbeat_ms: 1000,
    transition_ms: 8000,
    probe_ms: 2000,
    relay_retry_ms: 5000,
    batch: 8,
    frame_bytes: 1000,
    request_bytes: 65536,
  }
  c.poll = c.request = async () => {}
  c.exchange = async (m) => {
    if (m.input) https.push(m.input.seq)
  }
  c.direct = async () => {
    starts.push('direct')
    c.pc = { close() {} }
    await new Promise<void>(() => {})
  }
  c.quic = async () => {
    starts.push('quic')
    await new Promise<void>((_, reject) => {
      rejectOpen = reject
    })
  }
  c.signal = async () => {
    signals++
  }
  c.start({
    policy,
    seat: 1,
    capacity: 2,
    room: 'r',
    member: 'm',
    session: 's',
    resume: 'x',
    accepted: 0,
    input_seq: 0,
  })
  t.after(() => client.disconnect())
  function snapshot(path: string, n: number, extra = {}) {
    c.consume({
      path,
      generation: 3,
      transport_generation: n,
      direct_allowed: allowed,
      members: [0, 1],
      sources: { 0: 1, 1: 2 },
      accepted: 0,
      inputs: [],
      events: [],
      ...extra,
    })
  }
  snapshot('https', 1)
  return {
    c,
    client,
    starts,
    https,
    received,
    snapshot,
    signals: () => signals,
    reject: () => rejectOpen(Error('late handshake')),
  }
}

test('direct-first probes both immediately and sends HTTPS input while pending', async (t) => {
  const { c, client, starts, https } = seat(t)
  c.negotiate()
  c.tick()
  assert.deepEqual(starts, ['direct', 'quic'])
  assert.equal(client.activePath, 'https')
  client.sendInput({ move: 1 })
  await settle()
  assert.deepEqual(https, [1])
})

test('QUIC carries play while RTC finishes, then direct retires QUIC', (t) => {
  const { c, client, snapshot, signals, received } = seat(t)
  const rtc = c.rtc
  snapshot('quic', 2)
  assert.equal(client.activePath, 'quic')
  assert.ok(rtc && c.rtc === rtc)
  const signal = { type: 'offer', sdp: 'test' }
  snapshot('https', 1, { signal, generation: 2 })
  snapshot('https', 0, { signal })
  snapshot('https', 1, { signal, direct_allowed: false })
  assert.equal(signals(), 0)
  snapshot('https', 1, { signal, inputs: [{ generation: 3, from: 0, input: { seq: 7, data: 1 } }] })
  assert.equal(signals(), 1)
  assert.deepEqual(received, [])
  assert.equal(client.activePath, 'quic')
  snapshot('direct', 3)
  assert.equal(client.activePath, 'direct')
  assert.equal(c.relay, undefined)
  snapshot('quic', 2)
  assert.equal(client.activePath, 'direct')
})

test('direct wins first and a late QUIC rejection cannot undo it', async (t) => {
  const { c, client, snapshot, reject } = seat(t)
  snapshot('direct', 2)
  reject()
  await settle()
  assert.equal(client.activePath, 'direct')
  assert.equal(c.relay, undefined)
})

test('failed P2P leaves an established relay intact', (t) => {
  const { c, client, snapshot, starts } = seat(t)
  snapshot('quic', 2)
  c.failed('direct')
  assert.equal(client.activePath, 'quic')
  assert.ok(c.relay)
  assert.deepEqual(starts, ['direct', 'quic'])
})

test('a failed relay keeps RTC alive and respects retry backoff', async (t) => {
  const { c, client, snapshot, reject, starts } = seat(t)
  const rtc = c.rtc
  reject()
  await settle()
  snapshot('https', 2)
  c.negotiate()
  assert.ok(rtc && rtc === c.rtc)
  assert.deepEqual(starts, ['direct', 'quic'])
  snapshot('direct', 3)
  assert.equal(client.activePath, 'direct')
})

test('policy and eligibility still gate each candidate', (t) => {
  assert.deepEqual(seat(t, 'private', false).starts, ['quic'])
  assert.deepEqual(seat(t, 'https', false).starts, [])
  assert.deepEqual(seat(t, 'relay_first', false).starts, ['quic'])
  assert.deepEqual(seat(t, 'relay_first', true).starts, ['direct'])
  const solo = seat(t, 'direct_first', false)
  assert.deepEqual(solo.starts, ['quic'])
  solo.snapshot('https', 1, { generation: 4, direct_allowed: true })
  assert.deepEqual(solo.starts, ['quic', 'direct'])
})
