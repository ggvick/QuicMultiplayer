import { chromium, firefox } from 'playwright'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { QMServer } from '@qm/server'
import { X509Certificate } from 'node:crypto'
const url = 'https://localhost:8443'
const hash = Array.from(
  Buffer.from(
    new X509Certificate(readFileSync('.local/dev/chain.pem')).fingerprint256.replaceAll(':', ''),
    'hex',
  ),
)
const origin = 'https://localhost:9443'
let forward = false,
  lastPort,
  blockedPort
async function run(engine, mode, count, scenario = 'normal') {
  const tag = mode + '-' + (scenario === 'normal' ? count : scenario)
  const browser = await engine.launch({ args: engine === chromium ? ['--enable-quic'] : [] })
  const pages = []
  const sdk = new QMServer({
    url,
    game: mode,
    kid: 'a',
    privatePem: readFileSync('.local/dev/' + mode + '-a.pem', 'utf8'),
    audience: 'qm',
  })
  const { room } = await sdk.createRoom(mode === 'guest' ? 2 : 4)
  try {
    for (let i = 0; i < count; i++) {
      const page = await browser.newPage({ ignoreHTTPSErrors: true })
      pages.push(page)
      page.on('pageerror', (e) => console.error('Page error', e.name))
      if (scenario === 'relay-rtc' || scenario === 'offline' || (scenario === 'mixed' && i % 2))
        await page.addInitScript(() => {
          window.nativeTransport = globalThis.WebTransport
          Object.defineProperty(globalThis, 'WebTransport', { value: undefined, writable: true })
        })
      // Exercise both native WebTransport implementations in the same room.
      // Only hide API surface. Keep authentication and datagram I/O real.
      if (mode === 'guest' && scenario === 'normal')
        await page.addInitScript((modern) => {
          const proto = WebTransportDatagramDuplexStream.prototype
          if (modern) {
            Object.defineProperty(proto, 'writable', {
              get() {
                throw Error('legacy writer accessed')
              },
            })
          } else Object.defineProperty(proto, 'createWritable', { value: undefined })
        }, i === 0)
      await page.goto(origin)
      const { invite } = await sdk.invite(room, i)
      const { grant } = await sdk.joinRoom(room, i, invite, origin)
      await page.evaluate(
        async ({ grant, hash, url }) => {
          const { QMClient } = await import('/qm.js')
          window.log = { paths: [], inputs: [], events: [], status: [], pings: [] }
          window.q = new QMClient(url, {
            certificateHash: new Uint8Array(hash).buffer,
            onPath: (p) => log.paths.push(p),
            onInput: (from, v, seq) => log.inputs.push([q.activePath, v, from, seq]),
            onEvent: (_, v) => log.events.push(v),
            onLatency: (_, p) => log.pings.push(p),
            onStatus: (s) => log.status.push(s),
          })
          await q.connect(grant)
          if (JSON.stringify(q).includes(q.resumeCredential)) throw Error('credential leak')
        },
        { grant, hash: scenario === 'pin' && i === 0 ? hash.map((n) => n ^ 1) : hash, url },
      )
    }
    const [a, b] = pages
    const all = (path) => pages.map(() => path)
    const state = (p) => p.evaluate(() => [q.membershipGeneration, q.pathGeneration, q.activePath])
    async function play(paths, phase) {
      await Promise.all(
        pages.map((p, i) =>
          p.waitForFunction(
            ([v, n]) => q.activePath === v && q.members.length === n,
            [paths[i], count],
            { timeout: 22000 },
          ),
        ),
      )
      const label = tag + '/' + phase
      // Check the complete directed graph, including distinct players that
      // share a path. Replaceable input may be lost, so send a short pulse.
      const delivered = (p, i) =>
        p.evaluate(
          ({ paths, i, label }) =>
            paths.every(
              (_, j) =>
                i === j ||
                log.inputs.some(
                  ([path, data, from]) => path === paths[i] && data === label && from === j,
                ),
            ),
          { paths, i, label },
        )
      for (let n = 0; n < 10; n++) {
        await Promise.all(pages.map((p) => p.evaluate((v) => q.sendInput(v), label)))
        await b.waitForTimeout(100)
        if ((await Promise.all(pages.map(delivered))).every(Boolean)) break
      }
      assert.ok((await Promise.all(pages.map(delivered))).every(Boolean), label + ' input fanout')
      for (const [i, p] of pages.entries()) {
        assert.equal((await state(p))[2], paths[i])
        assert.ok(
          await p.evaluate(
            (tag) =>
              log.inputs.every(
                ([, data, from, seq], i, rows) =>
                  from !== q.seat &&
                  data.startsWith(tag + '/') &&
                  !rows.slice(0, i).some(([, , other, prev]) => from === other && seq <= prev),
              ),
            tag,
          ),
          'duplicate, misordered or cross-room input',
        )
      }
      console.log(engine.name(), label, paths.join(' '), 'all directions')
    }
    if (mode === 'guest' && scenario === 'normal') {
      await play(all('direct'), 'RTC')
      await a.evaluate(() => {
        q.sendEvent('before')
        q.pc.close()
        q.sendEvent('during')
      })
      await Promise.all(pages.map((p) => p.waitForFunction(() => q.activePath === 'quic')))
      // Replay the last direct sequence *on* the newly selected relay.
      await a.evaluate(() =>
        q.writer.write(
          new TextEncoder().encode(
            JSON.stringify({
              generation: q.generation,
              transport_generation: q.pathGeneration,
              kind: 'input',
              input: { seq: q.inputSeq, data: 'duplicate' },
            }),
          ),
        ),
      )
      await play(all('quic'), 'after-direct')
      for (const p of pages) {
        assert.equal(await p.evaluate(() => q.lastDatagramError), undefined)
        await p.evaluate(() => {
          window.oldReadable = q.wt.datagrams.readable
          window.oldWriter = q.writer
        })
      }
      const other = await state(b)
      await a.evaluate(() => q.wt.close())
      await play(['https', 'quic'], 'single-drop')
      assert.deepEqual(await state(b), other)
      await b.evaluate(() => q.wt.close())
      await play(all('https'), 'both-dropped')
      for (const p of pages) {
        assert.equal(
          await p.evaluate(() => {
            try {
              void oldWriter.desiredSize
              return false
            } catch (e) {
              return e instanceof TypeError && !oldReadable.locked && !q.reader && !q.writer
            }
          }),
          true,
        )
      }
      await play(all('quic'), 'automatic-upgrade')
    } else {
      const paths = all('quic')
      if (scenario === 'mixed') paths[1] = paths[3] = 'https'
      if (scenario === 'pin') paths[0] = 'https'
      if (scenario === 'relay-rtc') paths.fill('direct')
      if (scenario === 'https') paths.fill('https')
      if (scenario === 'offline' || scenario === 'blackhole') paths.fill('https')
      if (!['normal', 'https'].includes(scenario)) {
        await Promise.all(
          pages.map(
            (p, i) =>
              paths[i] === 'https' &&
              p.waitForFunction(() => log.status.includes('transport-failed')),
          ),
        )
      }
      await play(paths, 'initial')
      if (scenario === 'https') {
        for (const p of pages)
          assert.ok(
            await p.evaluate(() => !q.pc && !q.wt && !log.status.includes('transport-failed')),
          )
      }
      if (scenario === 'relay-rtc') {
        for (const p of pages)
          assert.ok(await p.evaluate(() => log.status.includes('transport-failed')))
      }
      await a.evaluate(() => q.sendEvent('before'))
      if (scenario === 'mixed') {
        const status = await (await fetch('http://127.0.0.1:9080/status')).json()
        const roomStatus = status.rooms.find(
          (r) => r.players.length === 4 && r.players[1].last_failure === 'unsupported',
        )
        assert.deepEqual(
          roomStatus.players.map((p) => p.path),
          paths,
        )
        for (const p of roomStatus.players) {
          assert.ok(p.traffic.rx_messages > 0 && p.traffic.tx_bytes > 0)
          if (p.path === 'quic') assert.ok(p.rtt_ms >= 0 && p.sent > 0 && p.lost <= p.sent)
          else assert.equal(p.last_failure, 'unsupported')
        }
        const stable = await state(a)
        await b.evaluate(() => {
          globalThis.WebTransport = window.nativeTransport
        })
        paths[1] = 'quic'
        await play(paths, 'upgrade-one')
        assert.deepEqual(await state(a), stable)
        const previous = await state(b)
        // Force the revoked poll's 403 to arrive before the real resume
        // response. Pending events must survive that race.
        await b.route(
          url + '/v2/resume',
          async (route) => {
            const response = await route.fetch()
            await b.evaluate(() => q.sendEvent('rotating'))
            await b.waitForTimeout(400)
            await route.fulfill({ response })
          },
          { times: 1 },
        )
        await b.evaluate(async () => {
          const old = q.resumeCredential
          await q.resume()
          if (q.resumeCredential === old) throw Error('resume credential not rotated')
        })
        await b.waitForFunction((prev) => q.membershipGeneration > prev, previous[0])
        await play(paths, 'resumed')
        await a.waitForFunction(() => log.events.includes('rotating'))
        assert.deepEqual(await a.evaluate(() => log.events), ['rotating'])
        assert.equal(await b.evaluate(() => log.status.includes('expired')), false)
        assert.equal((await state(a))[1], stable[1])
        await b.evaluate(() => q.setQuicEnabled(false))
        paths[1] = 'https'
        await play(paths, 'downgrade-one')
        await b.evaluate(() => q.setQuicEnabled(true))
        paths[1] = 'quic'
        await play(paths, 'manual-upgrade')
        assert.equal((await state(a))[1], stable[1])
      }
      if (scenario === 'blackhole') {
        forward = true
        await play(all('quic'), 'UDP-restored')
        const before = await Promise.all(pages.map(state))
        blockedPort = lastPort
        await Promise.race(pages.map((p) => p.waitForFunction(() => q.activePath === 'https')))
        const after = await Promise.all(pages.map(state))
        const healthy = after.findIndex((s) => s[2] === 'quic')
        assert.ok(healthy >= 0)
        assert.deepEqual(after[healthy], before[healthy])
        paths[healthy] = 'quic'
        await play(paths, 'heartbeat-loss')
        forward = false
        blockedPort = undefined
      }
      if (scenario === 'offline') {
        await b.evaluate(async () => {
          await q.resume()
          q.sendEvent('resumed')
        })
        await a.waitForFunction(() => log.events.includes('resumed'))
        await play(paths, 'resumed')
        await a.context().setOffline(true)
        await a.evaluate(() => q.sendEvent('recovered'))
        await a.waitForFunction(() => log.status.includes('qm-unreachable'), undefined, {
          timeout: 8000,
        })
        await a.context().setOffline(false)
        await b.waitForFunction(() => log.events.includes('recovered'), undefined, {
          timeout: 8000,
        })
        await play(paths, 'reconnected')
      }
    }
    await a.evaluate(() => q.sendEvent('after'))
    await b.waitForFunction(() => log.events.includes('after'))
    await b.waitForTimeout(300)
    assert.deepEqual(
      await b.evaluate(() => log.events),
      mode === 'guest' && scenario === 'normal'
        ? ['before', 'during', 'after']
        : scenario === 'offline'
          ? ['before', 'recovered', 'after']
          : ['before', 'after'],
    )
    await Promise.all(pages.map((p) => p.evaluate(() => q.disconnect())))
    console.log('ordered events delivered once')
  } catch (e) {
    for (const page of pages)
      console.error(
        await page
          .evaluate(() => ({
            paths: log.paths,
            inputs: log.inputs,
            events: log.events,
            status: log.status,
            pings: log.pings.slice(-4),
            membership: q.membershipGeneration,
            transport: q.pathGeneration,
            rtc: q.pc?.connectionState,
            wt: !!q.writer,
          }))
          .catch(() => null),
      )
    throw e
  } finally {
    await browser.close()
    await sdk.closeRoom(room)
  }
}
for (const engine of [chromium, firefox]) {
  if (process.argv[2] && engine.name() !== process.argv[2]) continue
  await run(engine, 'guest', 2)
  await Promise.all([run(engine, 'club', 4), run(engine, 'club', 4, 'mixed')])
  await run(engine, 'club', 2, 'pin')
  await run(engine, 'club', 2, 'offline')
}

if (process.argv[2] === 'policies') {
  for (const engine of [chromium, firefox]) {
    await run(engine, 'guest', 2, 'relay')
    await run(engine, 'guest', 2, 'relay-rtc')
    await run(engine, 'club', 2, 'https')
  }
}

if (!process.argv[2] || process.argv[2] === 'chromium') {
  const browser = await chromium.launch()
  try {
    const [a, b] = await Promise.all(
      [1, 2].map(async () => {
        const p = await browser.newPage({ ignoreHTTPSErrors: true })
        await p.goto(origin)
        return p
      }),
    )
    await a.selectOption('#mode', 'club')
    await a.click('#join')
    await a.waitForFunction(
      () => document.querySelector('#status').textContent === 'Check club pass',
    )
    await a.selectOption('#mode', 'guest')
    await a.click('#join')
    await a.waitForSelector('#ping:enabled')
    await b.click('#join')
    await Promise.all(
      [a, b].map((page) =>
        page.waitForFunction(() => document.querySelector('#stats').textContent.includes('direct')),
      ),
    )
    const pointers = async (x) => {
      for (const [page, peer, seat] of [
        [a, b, 0],
        [b, a, 1],
      ]) {
        await page.locator('#pad').hover({ position: { x, y: 80 } })
        await peer.waitForSelector('#p' + seat)
      }
    }
    await pointers(120)
    await a.click('#ping')
    await b.waitForSelector('#events li')
    await a.click('#drop')
    await Promise.all(
      [a, b].map((page) =>
        page.waitForFunction(() => document.querySelector('#stats').textContent.includes('quic')),
      ),
    )
    await a.locator('#p1').evaluate((e) => e.remove())
    await b.locator('#p0').evaluate((e) => e.remove())
    await pointers(160)
    console.log('Demo UI rejected bad pass, admitted guests and switched to QUIC')
  } finally {
    await browser.close()
  }
}

if (process.argv[2] === 'blackhole') {
  const { createSocket } = await import('node:dgram')
  const socket = createSocket('udp4')
  let received = 0
  const clients = new Map()
  // A distinct upstream socket per client keeps the real QUIC connections
  // independent. Only disposable loopback traffic crosses this UDP switch.
  socket.on('message', (data, peer) => {
    if (!forward || blockedPort === peer.port) {
      received++
      return
    }
    lastPort = peer.port
    if (!clients.has(peer.port)) {
      const upstream = createSocket('udp4')
      upstream.on('message', (reply) => {
        if (forward && blockedPort !== peer.port) socket.send(reply, peer.port, '127.0.0.1')
      })
      upstream.bind(0, '127.0.0.1')
      clients.set(peer.port, upstream)
    }
    clients.get(peer.port).send(data, 8443, '127.0.0.1')
  })
  await new Promise((resolve, reject) =>
    socket.once('error', reject).bind(18444, '127.0.0.1', resolve),
  )
  try {
    for (const engine of [chromium, firefox]) {
      const initial = received
      await run(engine, 'club', 2, 'blackhole')
      assert.ok(received > initial, 'expected real UDP attempts')
      console.log(engine.name(), 'dropped UDP datagrams, HTTPS fallback confirmed')
    }
  } finally {
    socket.close()
    for (const upstream of clients.values()) upstream.close()
  }
}
