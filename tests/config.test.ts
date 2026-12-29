import { spawnSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { X509Certificate } from 'node:crypto'
import test from 'node:test'
import assert from 'node:assert/strict'
const read = (f: string) => readFileSync('.local/dev/' + f)
const env = {
  QM_TLS_CERT: read('chain.pem').toString('base64'),
  QM_TLS_KEY: read('tls.key').toString('base64'),
  QM_GAMES_JSON: read('games.json').toString(),
}
function check(variables: object) {
  const result = spawnSync('target/debug/qm', ['check-config'], {
    encoding: 'utf8',
    env: { ...env, ...variables },
  })
  assert.ok(!/PRIVATE KEY|sensitive_value/.test(result.stdout + result.stderr), 'diagnostic leak')
  return result.status
}
test('environment-only and redacted validation failures', () => {
  assert.equal(check({}), 0)
  assert.equal(check({ QM_STUN_URLS: 'stun:host.example,stun:[::1]:3478' }), 0)
  for (const invalid of [
    { QM_FAKE: 'sensitive_value' },
    { QM_sensitive_value: 'unknown' },
    { QM_TLS_KEY: 'sensitive_value' },
    { QM_TLS_KEY_FILE: '/conflict' },
    { QM_PROXY: 'true' },
    { QM_ORIGINS: '*' },
    { QM_ORIGINS: 'https://localhost:9443,https://*.example' },
    { QM_STUN_URLS: 'stun:host.example:sensitive_value' },
    { QM_STUN_URLS: 'stun:sensitive_value@host.example' },
    { QM_STUN_URLS: 'stun:host.example:65536' },
    { QM_STUN_URLS: 'stun:host.example:0' },
    { QM_HTTPS_URL: 'http://example.org' },
    { QM_WT_URL: 'https://127.0.0.1:8443/v1/transport' },
    { QM_IDLE_S: '-1' },
    { QM_GAMES_JSON: 'sensitive_value' },
    { QM_QUIC_BIND: '0.0.0.0:443' },
  ]) {
    assert.equal(check(invalid), 1)
  }
  const games = JSON.parse(env.QM_GAMES_JSON)
  games[0].keys.a = games[1].keys.a.replaceAll('\n', '\r\n')
  assert.equal(check({ QM_GAMES_JSON: JSON.stringify(games) }), 1)
  games[0].keys.a = new X509Certificate(read('chain.pem')).publicKey.export({
    type: 'spki',
    format: 'pem',
  })
  assert.equal(check({ QM_GAMES_JSON: JSON.stringify(games) }), 1)
  games[0].keys.a = read('guest-a.pem').toString()
  assert.equal(check({ QM_GAMES_JSON: JSON.stringify(games) }), 1)
})
