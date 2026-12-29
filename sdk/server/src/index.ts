import { randomUUID } from 'node:crypto'
import { SignJWT, importPKCS8 } from 'jose'

export interface Backend {
  url: string
  game: string
  kid: string
  privatePem: string
  audience: string
}
export class CommandError extends Error {
  constructor(
    public status: number,
    public operation: string,
    reason: string,
  ) {
    super(reason)
  }
}

/** Instantiate once per game on a trusted backend. Never forward raw commands. */
export class QMServer {
  readonly #key: ReturnType<typeof importPKCS8>
  readonly #config: Omit<Backend, 'privatePem'>
  constructor({ url, game, kid, audience, privatePem }: Backend) {
    if (!url.startsWith('https://') || !URL.canParse(url) || new URL(url).origin !== url)
      throw Error('Expected a canonical HTTPS origin')
    this.#config = { url, game, kid, audience }
    this.#key = importPKCS8(privatePem, 'ES256')
  }
  private async execute<T>(action: string, params: object, op: string = randomUUID()): Promise<T> {
    const { url, game, kid, audience } = this.#config
    const info = await fetch(url + '/v2/info', {
      redirect: 'error',
      signal: AbortSignal.timeout(5000),
    })
    if (!info.ok) throw new CommandError(info.status, op, 'info unavailable')
    const { version, boot, command_s } = (await info.json()) as {
      version: number
      boot: string
      command_s: number
    }
    if (version !== 2) throw new CommandError(info.status, op, 'QM protocol v2 required')
    for (let attempt = 0; ; attempt++) {
      const now = Math.floor(Date.now() / 1000)
      const token = await new SignJWT({ boot, op, command: { action, params } })
        .setProtectedHeader({ alg: 'ES256', typ: 'qm-command+jwt', kid })
        .setIssuer(game)
        .setAudience(audience)
        .setIssuedAt(now)
        .setExpirationTime(now + command_s)
        .setJti(randomUUID())
        .sign(await this.#key)
      try {
        const r = await fetch(url + '/v2/commands', {
          method: 'POST',
          redirect: 'error',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ token }),
          signal: AbortSignal.timeout(5000),
        })
        if (!r.ok)
          throw new CommandError(
            r.status,
            op,
            ((await r.json().catch(() => ({}))) as { error?: string }).error ?? 'command failed',
          )
        return (await r.json()) as T
      } catch (e) {
        if (attempt || (e instanceof CommandError && e.status < 500)) throw e
      }
    }
  }
  createRoom(capacity: number, op?: string) {
    return this.execute<{ room: string }>('create_room', { capacity }, op)
  }
  invite(room: string, seat: number, op?: string) {
    return this.execute<{ invite: string }>('invite', { room, seat }, op)
  }
  joinRoom(room: string, seat: number, invite: string, origin: string, op?: string) {
    return this.execute<{ grant: string }>('join_room', { room, seat, invite, origin }, op)
  }
  kick(room: string, seat: number, op?: string) {
    return this.execute<{ ok: true }>('kick', { room, seat }, op)
  }
  closeRoom(room: string, op?: string) {
    return this.execute<{ ok: true }>('close_room', { room }, op)
  }
}
