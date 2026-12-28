// Local disposable credentials. Only the TLS key and public registry go to QM.
import { generateKeyPairSync, randomBytes } from 'node:crypto'
import { writeFileSync, mkdirSync, copyFileSync, chmodSync } from 'node:fs'
import { execFileSync } from 'node:child_process'
const dir = '.local/dev'
mkdirSync('.local', { recursive: true, mode: 0o700 })
try {
  mkdirSync(dir, { mode: 0o700 })
} catch (e) {
  if (e.code === 'EEXIST') throw Error('Move .local/dev aside before regenerating.')
  throw e
}
function save(file, value) {
  writeFileSync(dir + '/' + file, value, { mode: 0o600, flag: 'wx' })
}
execFileSync(
  'openssl',
  [
    'req',
    '-x509',
    '-newkey',
    'ec',
    '-pkeyopt',
    'ec_paramgen_curve:P-256',
    '-nodes',
    '-days',
    '10',
    '-subj',
    '/CN=localhost',
    '-addext',
    'subjectAltName=DNS:localhost,IP:127.0.0.1',
    '-keyout',
    dir + '/tls.key',
    '-out',
    dir + '/chain.pem',
  ],
  { stdio: 'ignore' },
)
const games = []
for (const [id, players, policy] of [
  ['guest', 2, 'direct_first'],
  ['club', 4, 'private'],
]) {
  const keys = {}
  for (const kid of ['a', 'b']) {
    const { publicKey, privateKey } = generateKeyPairSync('ec', { namedCurve: 'prime256v1' })
    keys[kid] = publicKey.export({ type: 'spki', format: 'pem' })
    save(id + '-' + kid + '.pem', privateKey.export({ type: 'pkcs8', format: 'pem' }))
  }
  games.push({
    id,
    enabled: true,
    keys,
    origins: [process.env.DEMO_ORIGIN ?? 'https://localhost:9443'],
    players,
    policy,
  })
}
save('games.json', JSON.stringify(games))
save('pass', randomBytes(16).toString('hex'))
// The mode-0700 parent restricts host access. Mount only this subdirectory.
mkdirSync(dir + '/mount', { mode: 0o755 })
chmodSync(dir + '/mount', 0o755)
for (const f of ['games.json', 'chain.pem', 'tls.key']) {
  copyFileSync(dir + '/' + f, dir + '/mount/' + f)
  chmodSync(dir + '/mount/' + f, 0o444)
}
