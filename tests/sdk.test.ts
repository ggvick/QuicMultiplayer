import test from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { randomUUID } from 'node:crypto'
import { inspect } from 'node:util'
import { SignJWT, importPKCS8 } from 'jose'
import { QMServer } from '@qm/server'
import { newer, QMClient } from '@qm/browser'
const url = process.env.TEST_URL ?? 'https://localhost:8443',
  origin = 'https://localhost:9443'
const read = (file: string) => readFileSync('.local/dev/' + file, 'utf8')
const backend = (game: string, kid = 'a', keyGame = game) =>
  new QMServer({ url, game, kid, privatePem: read(keyGame + '-' + kid + '.pem'), audience: 'qm' })
const post = (route: string, data: object, site = origin) =>
  fetch(url + '/v1/' + route, {
    method: 'POST',
    headers: { 'content-type': 'application/json', origin: site },
    body: JSON.stringify(data),
  })
const info = async () => await (await fetch(url + '/v1/info')).json()
test('only public discovery data crosses the API boundary', async () => {
  const response = await fetch(url + '/v1/info', { headers: { origin } })
  assert.equal(response.status, 200)
  assert.equal(response.headers.get('cache-control'), 'no-store')
  assert.equal(response.headers.get('access-control-allow-origin'), origin)
  assert.ok(!response.headers.has('set-cookie'))
  const allowed = new Set([
    'version',
    'boot',
    'https',
    'transport',
    'audience',
    'stun',
    'heartbeat_ms',
    'probe_ms',
    'transition_ms',
    'poll_ms',
    'command_s',
    'batch',
    'event_bytes',
    'request_bytes',
    'frame_bytes',
    'queue',
  ])
  const fields = Object.keys(await response.json())
  assert.ok(fields.length === allowed.size && fields.every((k) => allowed.has(k)))
  for (const path of ['/status', '/metrics', '/certificate', '/ready', '/.env', '/v1/info?x=1']) {
    assert.ok(!(await fetch(url + path)).ok)
  }
  const denied = await fetch(url + '/v1/info', { headers: { origin: 'https://other.test' } })
  assert.equal(denied.status, 403)
  assert.ok(!denied.headers.has('access-control-allow-origin'))
  const failure = await post('exchange', { session: 'sensitive_value' })
  assert.equal(failure.status, 403)
  assert.ok(!(await failure.text()).includes('sensitive_value'))
})
test('shared sequence vectors and browser boundary', () => {
  for (const [seq, last, expected] of JSON.parse(
    readFileSync('crates/qm-protocol/vectors.json', 'utf8'),
  ))
    assert.equal(newer(seq, last), expected)
  assert.throws(() => new QMClient('http://localhost'))
  for (const bad of [url + '/path', url + '?query', 'https://user@example.org']) {
    assert.throws(() => new QMClient(bad))
    assert.throws(
      () => new QMServer({ url: bad, game: 'guest', kid: 'a', audience: 'qm', privatePem: '' }),
    )
  }
  const sdk = backend('guest')
  assert.ok(!/PRIVATE KEY|privatePem/.test(JSON.stringify(sdk) + inspect(sdk, { depth: null })))
  assert.ok(
    !/jose|PKCS8|SignJWT|privatePem|node:crypto/.test(
      readFileSync('sdk/browser/dist/index.js', 'utf8'),
    ),
  )
})
test('verify pinning, freshness, boot, replay and signed operation retries', async () => {
  const { boot } = await info()
  const now = Math.floor(Date.now() / 1000)
  const key = await importPKCS8(read('guest-a.pem'), 'ES256')
  const op = randomUUID()
  const sign = (overrides = {}, header = {}) =>
    new SignJWT({
      iss: 'guest',
      aud: 'qm',
      boot,
      op,
      jti: randomUUID(),
      iat: now,
      exp: now + 30,
      command: { action: 'create_room', params: { capacity: 2 } },
      ...overrides,
    })
      .setProtectedHeader({ alg: 'ES256', kid: 'a', typ: 'qm-command+jwt', ...header })
      .sign(key)
  const send = (token: string) => post('commands', { token })
  const token = await sign()
  const r = await Promise.all([send(token), send(token)])
  assert.deepEqual(r.map((x) => x.status).sort(), [200, 409])
  const { room } = await r.find((x) => x.ok)!.json()
  assert.equal((await (await send(await sign())).json()).room, room)
  for (const bad of [
    { iss: 'club' },
    { aud: 'other' },
    { boot: 'old' },
    { exp: now - 1 },
    { iat: now + 60, exp: now + 90 },
    { exp: now + 90 },
  ]) {
    assert.equal((await send(await sign(bad))).status, 403)
  }
  for (const h of [{ kid: 'missing' }, { typ: 'JWT' }, { jku: 'https://invalid.example' }]) {
    assert.ok([400, 403].includes((await send(await sign({}, h))).status))
  }
  await backend('guest').closeRoom(room)
})
test('game isolation, rotating keys, invite and grant races, two clients, resume and kick', async () => {
  const a = backend('guest'),
    rotated = backend('guest', 'b'),
    b = backend('club')
  const { room } = await a.createRoom(2)
  const other = await b.createRoom(4)
  await assert.rejects(() => backend('guest', 'a', 'club').createRoom(2))
  await assert.rejects(() => b.invite(room, 0))
  await assert.rejects(() => a.closeRoom(other.room))
  async function enter(seat: number) {
    const { invite } = await rotated.invite(room, seat)
    const results = await Promise.allSettled([
      a.joinRoom(room, seat, invite, origin),
      a.joinRoom(room, seat, invite, origin),
    ])
    const winners = results.filter((x) => x.status === 'fulfilled')
    assert.equal(winners.length, 1)
    const claim = winners[0].value
    assert.equal((await post('sessions', claim, 'https://untrusted.example')).status, 403)
    const responses = await Promise.all([post('sessions', claim), post('sessions', claim)])
    assert.deepEqual(responses.map((r) => r.status).sort(), [200, 403])
    return responses.find((r) => r.ok)!.json()
  }
  const [x, y] = await Promise.all([enter(0), enter(1)])
  const exchange = (s: string, body = {}) => post('exchange', { session: s, ...body })
  const { generation } = await (await exchange(x.session)).json()
  const data = { generation, events: [{ seq: 1, data: 'hello' }], input: { seq: 1, data: 123 } }
  assert.ok((await exchange(x.session, data)).ok)
  assert.ok((await exchange(x.session, data)).ok)
  const response = await (await exchange(y.session)).json()
  assert.equal(response.inputs[0].input.data, 123)
  assert.deepEqual(
    response.events.map((e: any) => e.event.data),
    ['hello'],
  )
  const rotatedPlayer = await (await post('resume', { resume: y.resume })).json()
  assert.equal((await post('resume', { resume: y.resume })).status, 403)
  assert.equal((await exchange(y.session)).status, 403)
  assert.equal((await (await exchange(rotatedPlayer.session, { ack: 1 })).json()).events.length, 0)
  await a.kick(room, 0)
  assert.equal((await exchange(x.session)).status, 403)
  await rotated.closeRoom(room)
  assert.equal((await exchange(rotatedPlayer.session)).status, 403)
  await b.closeRoom(other.room)
})
