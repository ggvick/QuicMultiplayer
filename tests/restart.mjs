import { once } from 'node:events'
import { spawn } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { QMServer } from '@qm/server'
import assert from 'node:assert/strict'
const url = 'https://localhost:18443',
  origin = 'https://localhost:9443'
const post = (route, data) =>
  fetch(url + '/v2/' + route, {
    method: 'POST',
    headers: { origin, 'content-type': 'application/json' },
    body: JSON.stringify(data),
  })
async function withBoot(check) {
  const child = spawn('target/debug/qm', [], {
    env: {
      ...process.env,
      QM_HTTP_BIND: '127.0.0.1:18443',
      QM_QUIC_BIND: '127.0.0.1:18443',
      QM_HEALTH_PORT: '19080',
    },
  })
  try {
    for (let i = 0; i < 40; i++) {
      assert.equal(child.exitCode, null)
      const info = await fetch(url + '/v2/info')
        .then((r) => r.json())
        .catch(() => null)
      if (info) return await check(info.boot)
      await new Promise((r) => setTimeout(r, 250))
    }
    throw Error('test server failed to start')
  } finally {
    if (child.exitCode === null) {
      child.kill('SIGTERM')
      await once(child, 'exit')
    }
    assert.equal(child.exitCode, 0)
  }
}
const { before, session } = await withBoot(async (before) => {
  const api = new QMServer({
    url,
    game: 'guest',
    kid: 'a',
    audience: 'qm',
    privatePem: readFileSync('.local/dev/guest-a.pem', 'utf8'),
  })
  const { room } = await api.createRoom(2)
  const sessions = await Promise.all(
    [0, 1].map(async (seat) => {
      const { invite } = await api.invite(room, seat)
      const claim = await api.joinRoom(room, seat, invite, origin)
      const { session } = await (await post('sessions', claim)).json()
      assert.ok(session)
      return session
    }),
  )
  const [session] = sessions
  for (const [seat, sender] of sessions.entries()) {
    const { generation, transport_generation } = await (
      await post('exchange', { session: sender })
    ).json()
    assert.ok(
      (
        await post('exchange', {
          session: sender,
          generation,
          transport_generation,
          input: { seq: 1, data: seat },
        })
      ).ok,
    )
    const { inputs } = await (await post('exchange', { session: sessions[1 - seat] })).json()
    assert.equal(inputs[0].input.data, seat)
  }
  return { before, session }
})
await withBoot(async (boot) => {
  assert.notEqual(boot, before)
  assert.equal((await post('exchange', { session })).status, 403)
})
console.log('Restart changed boot ID and invalidated prior session')
