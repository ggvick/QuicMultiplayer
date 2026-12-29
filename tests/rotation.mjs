import { spawn, spawnSync } from 'node:child_process'
import { readFileSync, writeFileSync, renameSync, chmodSync, linkSync } from 'node:fs'
import { once } from 'node:events'
import assert from 'node:assert/strict'
import { setTimeout as delay } from 'node:timers/promises'
import { exercise, enter, api, post, url } from './relay.mjs'

const dir = process.argv[2],
  file = dir + '/acme.json',
  registry = dir + '/games.json'
const read = (f) => readFileSync(dir + '/' + f)
const exe = 'target/debug/qm'
const games = JSON.parse(readFileSync('.local/dev/games.json', 'utf8'))
const marker = 'NEVER_EXPORT_ACCOUNT_TEST'
const clean = (text) =>
  assert.ok(
    ![marker, 'PRIVATE KEY', 'Certificates', 'Account', 'certificate_der'].some((s) =>
      text.includes(s),
    ),
    'sensitive data in diagnostics',
  )
function replace(path, contents) {
  writeFileSync(path + '.part', contents, { mode: 0o600 })
  renameSync(path + '.part', path)
}
const write = (value) => replace(file, typeof value === 'string' ? value : JSON.stringify(value))
const record = (id, main = 'localhost') => ({
  domain: { main },
  certificate: Buffer.concat([read(id + '.pem'), read('ca.pem')]).toString('base64'),
  key: read(id + '.key').toString('base64'),
  Store: 'default',
})
const store = (...Certificates) => ({
  other: { Certificates: [record('other', 'other.test')] },
  only: { Account: { PrivateKey: marker }, extra: 1, Certificates },
})
const base = {
  QM_HTTP_BIND: '127.0.0.1:18443',
  QM_QUIC_BIND: '127.0.0.1:18443',
  QM_HTTPS_URL: url,
  QM_WT_URL: url + '/v2/transport',
  QM_HEALTH_PORT: '19080',
  QM_GAMES_JSON_FILE: registry,
  QM_TLS_RELOAD_INTERVAL_S: '30',
  QM_RELOAD_DEBOUNCE_MS: '50',
}
const env = {
  ...base,
  QM_TLS_SOURCE: 'traefik_acme',
  QM_TRAEFIK_RESOLVER: 'only',
  QM_TRAEFIK_ACME_FILE: file,
}
const pem = { ...base, QM_TLS_CERT_FILE: dir + '/chain.pem', QM_TLS_KEY_FILE: dir + '/tls.key' }
const pemPair = (id) => {
  replace(pem.QM_TLS_CERT_FILE, read(id + '.pem'))
  replace(pem.QM_TLS_KEY_FILE, read(id + '.key'))
}
replace(registry, JSON.stringify(games))
function check(settings, pattern) {
  const { stdout, stderr, status } = spawnSync(exe, ['check-config'], {
    env: settings,
    encoding: 'utf8',
  })
  clean(stdout + stderr)

  assert.equal(status, pattern ? 1 : 0)
  if (pattern) assert.ok(pattern.test(stderr), 'unexpected reason, expected ' + pattern)
}
check(env, /waiting/)
for (const empty of ['', {}, { only: { Account: { PrivateKey: marker }, Certificates: null } }]) {
  write(empty)
  check(env, /waiting/)
}
write(store(record('other', 'other.test'), record('A')))
check(env)
check({ ...env, QM_TRAEFIK_DOMAIN: 'wrong.test' }, /DOMAIN/)
check({ ...env, QM_TRAEFIK_RESOLVER: 'other' }, /exact/)
check({ ...env, QM_TRAEFIK_RESOLVER: 'missing' }, /resolver missing/)
check({ ...env, QM_TRAEFIK_RESOLVER: '' }, /RESOLVER/)
check({ ...env, QM_TLS_KEY: 'bad' }, /PEM inputs/)
check({ ...env, QM_TLS_SOURCE: 'unknown' }, /SOURCE/)
check({ ...env, QM_TRAEFIK_ACME_FILE: 'https://bad' }, /absolute/)
check({ ...env, QM_HTTPS_URL: 'https://other.test' }, /SAN mismatch/)
check({
  ...env,
  QM_HTTPS_URL: 'https://other.test',
  QM_PROXY: 'true',
  QM_TRUSTED_CIDRS: '127.0.0.1/32',
})
if (process.getuid() !== 0) {
  chmodSync(file, 0)
  check(env, /permission denied/)
  chmodSync(file, 0o600)
}
write(store({ ...record('A'), domain: { main: 'svc.test', sans: ['localhost'] } }))
check(env)
write(store(record('wild', '*.example.test')))
check({ ...env, QM_WT_URL: 'https://host.example.test/v2/transport' }, /exact/)
for (const [bad, pattern] of [
  [store(record('other', 'localhost')), /SAN mismatch/],
  [store(record('expired')), /expired/],
  [store(...Array(257).fill(null)), /256 certificates/],
  [store({ ...record('A'), certificate: '!!' }), /base64/],
  [store(record('A'), record('A')), /duplicate/],
  [
    store(record('A'), { ...record('B'), domain: { main: 'localhost', sans: ['other.test'] } }),
    /ambiguous/,
  ],
  [store({ ...record('A'), key: record('B').key }), /mismatch/],
  [store({ ...record('A'), key: '@' }), /base64/],
  ['{"only":{},"only":{}}', /duplicate/],
  ['{"Account":"' + marker + '",', /invalid/],
  [' '.repeat(4194305), /4 MiB/],
]) {
  write(bad)
  check(env, pattern)
}
write(store(record('B'), record('A')))
check(env)
pemPair('A')
check(pem)
check({ ...pem, QM_TRAEFIK_DOMAIN: 'localhost' }, /clear Traefik/)
console.log('Synthetic selection, SAN, validity, limits, permission and conflict checks passed')
function cli(...args) {
  const r = spawnSync(exe, args, {
    env: { QM_HEALTH_PORT: base.QM_HEALTH_PORT },
    encoding: 'utf8',
    timeout: 3000,
  })
  clean(r.stdout + r.stderr)
  return r
}
function status() {
  const r = cli('status', '--json')
  if (r.status === 0) return JSON.parse(r.stdout)
}
async function until(pred, timeout = 4500) {
  const end = Date.now() + timeout
  do {
    const s = status()
    if (s && pred(s)) return s
    await delay(80)
  } while (Date.now() < end)
  throw Error('state transition timed out: ' + String(pred))
}
function verify(id, success = true) {
  const r = spawnSync(
    'target/debug/examples/relay_check',
    [base.QM_WT_URL, dir + '/ca.pem', dir + '/' + id + '.pem'],
    { timeout: 3500, encoding: 'utf8' },
  )
  clean(r.stdout + r.stderr)
  assert.equal(r.status === 0, success, 'fresh QUIC handshake ' + id)
}
async function run(settings, test) {
  const child = spawn(exe, [], { env: settings })
  let logs = ''
  child.stdout.on('data', (b) => (logs += b))
  child.stderr.on('data', (b) => (logs += b))
  try {
    await until(() => true)
    await test()
  } finally {
    if (child.exitCode === null) {
      child.kill()
      await once(child, 'exit')
    }
    clean(logs)
    assert.equal(child.exitCode, 0)
  }
}
write(store(record('A')))
await run(env, async () => {
  verify('A')
  const guest = api('guest')
  const guestSession = await enter(guest, (await guest.createRoom(2)).room, 0)
  await exercise(async (inputs) => {
    write('{"only":{"Account":{"PrivateKey":"' + marker + '"}')
    await until((s) => s.certificate.state === 'degraded')
    verify('A')
    const viewer = spawnSync(
      'script',
      ['-qec', 'stty rows 32 cols 120 && exec target/debug/qm tui', '/dev/null'],
      {
        env: { QM_HEALTH_PORT: base.QM_HEALTH_PORT, TERM: 'xterm', PATH: process.env.PATH },
        input: '\t\t\trq',
        encoding: 'utf8',
        timeout: 4000,
      },
    )
    clean(viewer.stdout + viewer.stderr)
    assert.ok(viewer.status === 0 && viewer.stdout.includes('CERTIFICATE'), 'diagnostic TUI')
    for (const text of ['seat 0', 'seat 1', 'RTT', 'server packets', 'QM RX', 'last failure'])
      assert.ok(viewer.stdout.includes(text), 'missing player diagnostic ' + text)
    await inputs()
    write(store(record('A'), record('B')))
    await until((s) => s.certificate.state === 'healthy' && s.certificate.revision >= 2)
    verify('B')
    await inputs()
    const rev = status().certificate.revision
    replace(registry, '{')
    await until((s) => s.certificate.state === 'degraded')
    await inputs()
    delete games[0].keys.a
    replace(registry, JSON.stringify(games))
    await until((s) => s.certificate.revision > rev)
    await assert.rejects(() => guest.createRoom(2))
    await api('guest', 'b').createRoom(2)
    assert.equal((await post('exchange', { session: guestSession })).status, 200)
    games[0].enabled = false
    replace(registry, JSON.stringify(games))
    await until((s) => s.games.some((g) => g.game === 'guest' && !g.enabled))
    assert.equal((await post('exchange', { session: guestSession })).status, 403)
    await inputs()
  })
  console.log('QUIC A → broken write → A → B with continuous relay and live registry passed')
})
await run(pem, async () => {
  verify('A')
  replace(pem.QM_TLS_CERT_FILE, read('B.pem'))
  await until((s) => s.certificate.state === 'degraded')
  verify('A')
  replace(pem.QM_TLS_KEY_FILE, read('B.key'))
  await until((s) => s.certificate.state === 'healthy')
  verify('B')
})
write({})
await run(env, async () => {
  assert.equal(cli('healthcheck').status, 1)
  assert.equal(status().certificate.state, 'waiting')
  write(store(record('A')))
  await until((s) => s.overview.api_ready)
  verify('A')
})
write({})
await run({ ...env, QM_PROXY: 'true', QM_TRUSTED_CIDRS: '127.0.0.1/32' }, async () => {
  const fallback = async () => {
    assert.equal(cli('healthcheck').status, 0)
    assert.equal(
      (
        await fetch('http://127.0.0.1:18443/v2/info', {
          headers: { 'x-forwarded-proto': 'https', 'x-forwarded-for': '192.0.2.1' },
        })
      ).status,
      200,
    )
  }
  await fallback()
  write(store(record('short')))
  await until((s) => s.certificate.state === 'expiring')
  verify('short')
  await until((s) => !s.overview.quic_ready, 16000)
  verify('short', false)
  await fallback()
  write(store(record('B')))
  await until((s) => s.overview.quic_ready)
  verify('B')
})
console.log('PEM reload, first issuance, certificate expiry, fallback and recovery passed')

// Write through a second name to avoid an event at the watched path.
write(store(record('A')))
const alias = dir + '/unwatched'
linkSync(file, alias)
await run({ ...env, QM_TLS_RELOAD_INTERVAL_S: '1' }, async () => {
  await delay(250)
  verify('A')
  writeFileSync(alias, JSON.stringify(store(record('B'))))
  await until((s) => s.certificate.revision === 2)
  verify('B')
  write(store(record('B')))
  await delay(1200)
  assert.equal(status().certificate.revision, 2)
})
console.log('Periodic recovery and unchanged revision passed')
