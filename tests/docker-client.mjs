import { writeFileSync } from 'node:fs'
import { execFileSync } from 'node:child_process'
import { setTimeout as delay } from 'node:timers/promises'
const { TEST_URL, PEBBLE } = process.env
if (PEBBLE) {
  const root = await fetch('https://issuer.test:15000/roots/0')
  if (!root.ok) throw Error('test root unavailable')
  writeFileSync('anchor.pem', await root.text())
  process.env.NODE_EXTRA_CA_CERTS = '/proof/anchor.pem'
}
for (let i = 0; i < 40; i++) {
  try {
    execFileSync(
      'node',
      ['-e', "fetch(process.env.TEST_URL+'/v1/info').then(r=>process.exit(r.ok?0:1))"],
      { stdio: 'ignore' },
    )
    break
  } catch {
    if (i === 39) throw Error('trusted HTTPS readiness failed')
    await delay(500)
  }
}
for (const args of [['--test', 'tests/sdk.test.ts'], ['tests/relay.mjs']]) {
  const result = await import('node:child_process').then(({ spawnSync }) =>
    spawnSync('node', args, { encoding: 'utf8', timeout: 40000 }),
  )
  if (result.status !== 0) {
    const known = [
      'shared sequence',
      'verify pinning',
      'game isolation',
      'relay verification failed',
      'fetch failed',
      'ECONNREFUSED',
      'certificate',
      'AssertionError',
      'timeout',
      'EACCES',
      'ENOENT',
      'EAI_AGAIN',
      'ENOTFOUND',
      '403',
      '502',
      'UND_ERR',
      'ERR_TLS',
      'ERR_INVALID',
      'EPIPE',
    ]
    const failure = result.stdout + result.stderr
    console.error(
      'verification failed',
      args.at(-1),
      known.filter((k) => failure.includes(k)).join(','),
    )
    process.exit(1)
  }
}
console.log(
  'Two games, replay, isolation, concurrent players, trusted HTTPS poll and WebTransport passed',
)
