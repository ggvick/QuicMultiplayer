import { createServer } from 'node:https'
import { readFileSync } from 'node:fs'
import { X509Certificate, timingSafeEqual } from 'node:crypto'
import { QMServer } from '@qm/server'
const read = (name) => readFileSync('.local/dev/' + name)
const origin = process.env.DEMO_ORIGIN ?? 'https://localhost:9443',
  url = process.env.DEMO_API ?? 'https://localhost:8443'
const transport = process.env.DEMO_WT ?? 'https://127.0.0.1:8443'
for (const s of [origin, url, transport])
  if (new URL(s).origin !== s || !s.startsWith('https://'))
    throw Error('Expected canonical HTTPS origin')
const cert = process.env.DEMO_CERT ? readFileSync(process.env.DEMO_CERT) : read('chain.pem')
const hash = process.env.DEMO_CERT
  ? null
  : Array.from(Buffer.from(new X509Certificate(cert).fingerprint256.replaceAll(':', ''), 'hex'))
const games = new Map()
for (const [game, size] of [
  ['guest', 2],
  ['club', 4],
]) {
  const sdk = new QMServer({
    game,
    url,
    audience: 'qm',
    kid: 'a',
    privatePem: read(game + '-a.pem').toString(),
  })
  games.set(game, { sdk, size, next: 0 })
}
const assets = new Map([
  ['/', ['text/html', 'examples/index.html']],
  ['/demo.js', ['text/javascript', 'examples/demo.js']],
  ['/qm.js', ['text/javascript', 'sdk/browser/dist/index.js']],
])
createServer(
  { key: process.env.DEMO_KEY ? readFileSync(process.env.DEMO_KEY) : read('tls.key'), cert },
  async (req, res) => {
    res.setHeader('Cache-Control', 'no-store')
    res.setHeader(
      'Content-Security-Policy',
      "default-src 'self'; connect-src 'self' " +
        url +
        ' ' +
        transport +
        "; style-src 'unsafe-inline'; frame-ancestors 'none'",
    )
    if (req.method === 'GET' && assets.has(req.url)) {
      const [type, file] = assets.get(req.url)
      res.setHeader('Content-Type', type)
      res.end(readFileSync(file))
      return
    }
    // No browser-provided room IDs, actions, seat numbers, keys or token claims.
    const id = req.url === '/guest' ? 'guest' : req.url === '/club' ? 'club' : ''
    const g = games.get(id)
    if (req.method !== 'POST' || req.headers.origin !== origin || !g) {
      res.writeHead(403).end()
      return
    }
    if (id === 'club') {
      const pass = Buffer.from(req.headers['x-club-pass'] ?? ''),
        expected = read('pass')
      if (pass.length !== expected.length || !timingSafeEqual(pass, expected)) {
        res.writeHead(403).end()
        return
      }
    }
    try {
      const seat = g.next++ % g.size
      if (!seat) g.room = g.sdk.createRoom(g.size)
      const { room } = await g.room
      const { invite } = await g.sdk.invite(room, seat)
      const { grant } = await g.sdk.joinRoom(room, seat, invite, origin)
      res.setHeader('Content-Type', 'application/json')
      res.end(JSON.stringify({ grant, hash, url }))
    } catch {
      res.writeHead(503).end()
    }
  },
).listen(Number(new URL(origin).port || 443), process.env.DEMO_BIND ?? '127.0.0.1', () =>
  console.log(origin),
)
