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
async function run(engine, mode, count, blocked = false) {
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
      if (blocked === true)
        await page.addInitScript(() =>
          Object.defineProperty(globalThis, 'WebTransport', { value: undefined }),
        )
      // Exercise both native WebTransport implementations in the same room.
      // Only hide API surface. Keep authentication and datagram I/O real.
      if (mode === 'guest')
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
            onInput: (_, v) => log.inputs.push([q.activePath, v]),
            onEvent: (_, v) => log.events.push(v),
            onLatency: (_, p) => log.pings.push(p),
            onStatus: (s) => log.status.push(s),
          })
          await q.connect(grant)
          if (JSON.stringify(q).includes(q.resumeCredential)) throw Error('credential leak')
        },
        { grant, hash, url },
      )
    }
    const [a, b] = pages
    async function path(expected) {
      await Promise.all(
        pages.map((p) =>
          p.waitForFunction((v) => log.paths.at(-1) === v, expected, { timeout: 22000 }),
        ),
      )
      if (expected === 'quic' && mode === 'guest') {
        // Replay the last direct input on the new generation before the first
        // legitimate QUIC input. The recipient must retain the sender cursor.
        await a.evaluate(async () =>
          q.writer.write(
            new TextEncoder().encode(
              JSON.stringify({
                generation: q.generation,
                kind: 'input',
                input: { seq: q.inputSeq, data: 'duplicate' },
              }),
            ),
          ),
        )
      }
      for (let i = 0; i < 6; i++) {
        await a.evaluate((v) => q.sendInput(v), expected)
        await b.waitForTimeout(125)
        if (
          (
            await Promise.all(
              pages
                .slice(1)
                .map((p) =>
                  p.evaluate((v) => log.inputs.some(([p, d]) => p === v && d === v), expected),
                ),
            )
          ).every(Boolean)
        )
          break
      }
      for (const p of pages.slice(1))
        await p.waitForFunction((v) => log.inputs.some(([p, d]) => p === v && d === v), expected, {
          timeout: 3000,
        })
      console.log(engine.name(), mode, count, 'input via', expected)
    }
    if (blocked) {
      await a.waitForFunction(() => log.status.includes('transport-failed'))
      await path('https')
    } else await path(mode === 'guest' ? 'direct' : 'quic')
    await a.evaluate(() => q.sendEvent('before'))
    if (mode === 'guest') {
      await a.evaluate(() => {
        q.pc.close()
        q.sendEvent('during')
      })
      await path('quic')
      await b.evaluate(() => q.sendInput('reverse'))
      await a.waitForFunction(() => log.inputs.some(([p, d]) => p === 'quic' && d === 'reverse'))
      for (const p of pages) {
        assert.equal(await p.evaluate(() => q.lastDatagramError), undefined)
        await p.evaluate(() => {
          window.oldReadable = q.wt.datagrams.readable
          window.oldWriter = q.writer
        })
      }
      assert.equal(
        await b.evaluate(() => log.inputs.some(([, data]) => data === 'duplicate')),
        false,
      )
      await a.evaluate(() => q.wt.close())
      await path('https')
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
      console.log('Modern and legacy clients exchanged QUIC input both ways and released streams')
    }
    await a.evaluate(() => q.sendEvent('after'))
    await b.waitForFunction(() => log.events.includes('after'))
    await b.waitForTimeout(500)
    assert.deepEqual(
      await b.evaluate(() => log.events),
      mode === 'guest' ? ['before', 'during', 'after'] : ['before', 'after'],
    )
    if (blocked) {
      await b.evaluate(async () => {
        const old = q.resumeCredential
        await q.resume()
        if (q.resumeCredential === old) throw Error('resume credential not rotated')
      })
      await b.evaluate(() => q.sendEvent('resumed'))
      await a.waitForFunction(() => log.events.includes('resumed'))
      await a.context().setOffline(true)
      await a.evaluate(() => q.sendEvent('recovered'))
      await a.waitForFunction(() => log.status.includes('qm-unreachable'), undefined, {
        timeout: 8000,
      })
      await a.context().setOffline(false)
      await b.waitForFunction(() => log.events.includes('recovered'), undefined, { timeout: 8000 })
      assert.equal(await b.evaluate(() => log.events.filter((e) => e === 'recovered').length), 1)
    }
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
            attempt: q.attempt,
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
  await run(engine, 'club', 4)
  await run(engine, 'club', 2, true)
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
    await b.waitForFunction(() => document.querySelector('#stats').textContent.includes('direct'))
    await a.click('#ping')
    await b.waitForSelector('#events li')
    await a.click('#drop')
    await b.waitForFunction(() => document.querySelector('#stats').textContent.includes('quic'))
    console.log('Demo UI rejected bad pass, admitted guests and switched to QUIC')
  } finally {
    await browser.close()
  }
}

if (process.argv[2] === 'blackhole') {
  const { createSocket } = await import('node:dgram')
  const socket = createSocket('udp4')
  let received = 0
  socket.on('message', () => received++)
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
  }
}
