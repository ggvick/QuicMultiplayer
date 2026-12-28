export type Path = 'https' | 'quic' | 'direct'
export type Status = 'online' | 'transport-failed' | 'qm-unreachable' | 'expired' | 'disconnected'
export interface Callbacks {
  onPath?: (path: Path, generation: number) => void
  onStatus?: (status: Status) => void
  onInput?: (from: number, data: unknown, sequence: number) => void
  onEvent?: (from: number, data: unknown, cursor: number) => void
  onLatency?: (milliseconds: number, path: Path) => void
  /** Optional short-lived WebTransport certificate pin for local development. */
  certificateHash?: ArrayBuffer
}
type Info = {
  transport: string
  stun: string[]
  poll_ms: number
  heartbeat_ms: number
  probe_ms: number
  transition_ms: number
  batch: number
  event_bytes: number
  request_bytes: number
  queue: number
  frame_bytes: number
}
type Session = {
  session: string
  resume: string
  seat: number
  capacity: number
  accepted: number
  input_seq: number
  member: string
  policy: 'direct_first' | 'relay_first' | 'private' | 'https'
}
type Message = { seq: number; data: unknown }
type Snapshot = {
  generation: number
  path: Path
  members: number[]
  sources: Record<number, number>
  events: { cursor: number; from: number; event: Message }[]
  inputs: { generation: number; from: number; input: Message }[]
  accepted: number
  ticket?: string
  signal?: RTCSessionDescriptionInit
}
type Packet = {
  kind: 'probe' | 'echo' | 'input'
  generation: number
  nonce?: string
  from?: number
  input?: Message
}
const delay = (ms: number) => new Promise<void>((r) => setTimeout(r, ms))
const encoder = new TextEncoder()
export function newer(seq: number, last: number) {
  return Number.isSafeInteger(seq) && seq > last
}
export class QMError extends Error {
  constructor(
    public status: number,
    reason: string,
  ) {
    super(reason)
  }
}

/** One instance per player. Keep this instance to retain cursors during resume. */
export class QMClient {
  private info!: Info
  #auth?: Session
  private generation = 0
  private epoch = 0
  private path: Path = 'https'
  private members: number[] = []
  private sources: Record<number, number> = {}
  private ack = 0
  private inputSeq = 0
  private eventSeq = 0
  private latest?: Message
  private pending: Message[] = []
  private received = new Map<number, number>()
  private sending = false
  private status?: Status
  private attempt?: Path
  private plan: Path[] = []
  private pc?: RTCPeerConnection
  private channel?: RTCDataChannel
  private wt?: WebTransport
  private writer?: WritableStreamDefaultWriter<Uint8Array>
  private timer?: ReturnType<typeof setInterval>
  private deadline = 0
  private nonce = ''
  private echoes = new Set<number>()
  private ping = 0
  private voted = false
  private stop = new AbortController()
  constructor(
    readonly url: string,
    private callbacks: Callbacks = {},
  ) {
    if (!url.startsWith('https://') || !URL.canParse(url) || new URL(url).origin !== url)
      throw Error('Expected a canonical HTTPS origin')
  }
  get activePath() {
    return this.path
  }
  get seat() {
    return this.#auth?.seat
  }
  get resumeCredential() {
    return this.#auth?.resume
  }
  private report(s: Status) {
    if (this.status !== s) {
      this.status = s
      this.callbacks.onStatus?.(s)
    }
  }
  private async request<T>(route: string, body?: object, wait = false): Promise<T> {
    const timeout = AbortSignal.timeout((wait ? this.info.poll_ms : 0) + 8000)
    const r = await fetch(this.url + '/v1/' + route, {
      method: body ? 'POST' : 'GET',
      redirect: 'error',
      credentials: 'omit',
      cache: 'no-store',
      headers: body ? { 'content-type': 'application/json' } : undefined,
      body: body ? JSON.stringify(body) : undefined,
      signal: AbortSignal.any([this.stop.signal, timeout]),
    })
    if (!r.ok)
      throw new QMError(r.status, (await r.json().catch(() => ({}))).error ?? 'request failed')
    return await r.json()
  }
  async connect(grant: string) {
    if (this.#auth) throw Error('already connected')
    this.info = await this.request<Info>('info')
    this.ack = this.eventSeq = this.inputSeq = 0
    this.pending = []
    this.latest = undefined
    this.start(await this.request<Session>('sessions', { grant }))
  }
  async resume(resume = this.resumeCredential) {
    if (!resume) throw Error('missing resume credential')
    this.info = await this.request<Info>('info')
    const auth = await this.request<Session>('resume', { resume })
    if (auth.member !== this.#auth?.member) {
      this.ack = this.eventSeq = this.inputSeq = 0
      this.pending = []
      this.latest = undefined
    }
    this.start(auth)
  }
  private start(auth: Session) {
    this.reset()
    this.#auth = auth
    this.generation = 0
    this.path = 'https'
    this.received.clear()
    this.sources = {}
    this.eventSeq = Math.max(this.eventSeq, auth.accepted)
    this.inputSeq = Math.max(this.inputSeq, auth.input_seq)
    this.pending = this.pending.filter((m) => m.seq > auth.accepted)
    this.report('online')
    void this.poll(this.epoch)
  }
  private reset() {
    this.epoch++
    this.stop.abort()
    this.stop = new AbortController()
    this.closeFast()
    this.sending = false
  }
  async disconnect() {
    const session = this.#auth?.session
    this.reset()
    this.path = 'https'
    this.#auth = undefined
    this.report('disconnected')
    if (session) await this.request('exchange', { session, leave: true })
  }
  private failure(error: unknown) {
    if (error instanceof QMError && error.status === 403) {
      this.reset()
      this.#auth = undefined
      this.report('expired')
    } else if (!(error instanceof QMError) || error.status >= 500) this.report('qm-unreachable')
  }
  private async exchange(extra: object, wait = false) {
    if (!this.#auth) throw Error('disconnected')
    const epoch = this.epoch
    const start = performance.now()
    const r = await this.request<Snapshot>(
      'exchange',
      { session: this.#auth.session, ack: this.ack, generation: this.generation, wait, ...extra },
      wait,
    )
    if (epoch !== this.epoch) throw Error('obsolete session')
    if (this.status === 'qm-unreachable') this.report('online')
    if (!wait && this.path === 'https')
      this.callbacks.onLatency?.(performance.now() - start, 'https')
    this.consume(r)
    return r
  }
  private async poll(epoch: number) {
    let backoff = 250
    while (epoch === this.epoch) {
      try {
        await this.exchange({}, true)
        backoff = 250
      } catch (e) {
        if (epoch !== this.epoch) return
        this.failure(e)
        await delay(backoff)
        backoff = Math.min(backoff * 2, 5000)
      }
    }
  }
  sendEvent(data: unknown) {
    if (!this.#auth) throw Error('disconnected')
    if (this.pending.length >= this.info.queue) throw Error('event queue full')
    const text = JSON.stringify(data)
    if (!text || encoder.encode(text).length > this.info.event_bytes)
      throw Error('invalid or oversized event')
    this.pending.push({ seq: ++this.eventSeq, data: JSON.parse(text) })
    void this.flush()
  }
  sendInput(data: unknown) {
    if (!this.#auth) throw Error('disconnected')
    const text = JSON.stringify(data)
    if (!text) throw Error('invalid input')
    const input = { seq: ++this.inputSeq, data: JSON.parse(text) }
    if (encoder.encode(JSON.stringify(input)).length > this.info.frame_bytes - 128)
      throw Error('input too large')
    if (
      this.path !== 'https' &&
      this.write({ kind: 'input', generation: this.generation, input })
    ) {
      this.latest = undefined
      return
    }
    this.latest = input
    void this.flush()
  }
  private async flush() {
    if (this.sending || !this.#auth) return
    const epoch = this.epoch
    this.sending = true
    let backoff = 250
    try {
      while (epoch === this.epoch && (this.pending.length || this.latest)) {
        if (this.latest && this.path !== 'https') {
          const sent = this.write({
            kind: 'input',
            generation: this.generation,
            input: this.latest,
          })
          if (sent) this.latest = undefined
          if (!this.pending.length) {
            if (!sent) await delay(32)
            continue
          }
        }
        const input = this.path === 'https' ? this.latest : undefined
        if (input) this.latest = undefined
        try {
          const events = this.pending.slice(0, this.info.batch)
          while (
            events.length &&
            encoder.encode(JSON.stringify(events)).length +
              (input ? this.info.frame_bytes : 0) +
              512 >
              this.info.request_bytes
          )
            events.pop()
          await this.exchange({ events, input })
          backoff = 250
        } catch (e) {
          if (epoch !== this.epoch) return
          this.failure(e)
          await delay(backoff)
          backoff = Math.min(backoff * 2, 5000)
        }
      }
    } finally {
      if (epoch === this.epoch) this.sending = false
    }
  }
  private consume(r: Snapshot) {
    this.eventSeq = Math.max(this.eventSeq, r.accepted)
    this.pending = this.pending.filter((m) => m.seq > r.accepted)
    for (const e of r.events)
      if (e.cursor > this.ack) {
        this.ack = e.cursor
        this.callbacks.onEvent?.(e.from, e.event.data, e.cursor)
      }
    if (r.generation < this.generation) return
    if (r.generation !== this.generation) {
      const old = this.path
      const same =
        this.members.length === r.members.length &&
        this.members.every((s) => this.sources[s] === r.sources[s])
      this.path = r.path
      this.generation = r.generation
      this.members = r.members
      for (const seat of this.received.keys()) {
        if (this.sources[seat] !== r.sources[seat]) this.received.delete(seat)
      }
      this.sources = r.sources
      if (r.path === 'https') {
        this.closeFast()
        const { capacity, policy } = this.#auth!
        this.plan =
          policy === 'https'
            ? []
            : capacity !== 2 || policy === 'private'
              ? ['quic']
              : policy === 'relay_first'
                ? ['quic', 'direct']
                : ['direct', 'quic']
        if (same && old !== 'https') this.plan = this.plan.slice(this.plan.indexOf(old) + 1)
        if (r.members.length > 1) this.next()
      } else if (this.attempt !== r.path) {
        this.downgrade()
      } else {
        this.deadline = Date.now() + this.info.probe_ms * 2
        this.ping = 0
        this.echoes.clear()
        this.report('online')
      }
      this.callbacks.onPath?.(r.path, r.generation)
      void this.flush()
    }
    const pc = this.pc
    if (r.signal && pc)
      void this.signal(pc, r.signal).catch(() => {
        if (this.pc === pc) this.failed('direct')
      })
    for (const f of r.inputs)
      if (f.generation === this.generation && this.path === 'https') this.input(f.from, f.input)
  }
  private input(from: number, input: Message) {
    if (!newer(input.seq, this.received.get(from) ?? 0)) return
    this.received.set(from, input.seq)
    this.callbacks.onInput?.(from, input.data, input.seq)
  }
  private closeFast() {
    clearInterval(this.timer)
    this.attempt = undefined
    const pc = this.pc,
      wt = this.wt
    this.pc = undefined
    this.channel = undefined
    this.wt = undefined
    this.writer = undefined
    pc?.close()
    try {
      wt?.close()
    } catch {}
  }
  private downgrade() {
    const epoch = this.epoch,
      generation = this.generation
    const retry = async () => {
      while (epoch === this.epoch && generation === this.generation && this.path !== 'https') {
        try {
          await this.exchange({ ready: 'https' })
        } catch (e) {
          if (epoch === this.epoch) this.failure(e)
        }
        await delay(this.info.heartbeat_ms)
      }
    }
    void retry()
  }
  private failed(p: Path) {
    if (p !== this.attempt) return
    this.closeFast()
    this.report('transport-failed')
    if (this.path !== 'https') this.downgrade()
    else this.next()
  }
  private next() {
    const p = this.plan.shift()
    if (!p) return
    this.attempt = p
    this.voted = false
    this.ping = 0
    this.nonce = ''
    this.echoes.clear()
    this.deadline = Date.now() + this.info.transition_ms
    this.timer = setInterval(() => this.tick(), Math.min(250, this.info.heartbeat_ms))
    const gen = this.generation,
      epoch = this.epoch
    void (p === 'direct' ? this.direct() : this.quic()).catch(() => {
      if (this.generation === gen && epoch === this.epoch) this.failed(p)
    })
  }
  private tick() {
    if (!this.attempt) return
    const t = Date.now()
    if (t > this.deadline) {
      this.failed(this.attempt)
      return
    }
    if (!this.writer && this.channel?.readyState !== 'open') return
    if (
      !this.ping ||
      (this.echoes.size === this.members.length - 1 && t - this.ping >= this.info.heartbeat_ms)
    ) {
      this.ping = t
      this.nonce = crypto.randomUUID()
      this.echoes.clear()
    }
    if (this.echoes.size < this.members.length - 1)
      this.write({ kind: 'probe', nonce: this.nonce, generation: this.generation })
  }
  private write(packet: Packet) {
    const text = JSON.stringify(packet)
    if (this.channel?.readyState === 'open') {
      if (this.channel.bufferedAmount > this.info.frame_bytes * 2) return false
      try {
        this.channel.send(text)
        return true
      } catch {
        return false
      }
    }
    const writer = this.writer
    if (!writer || (writer.desiredSize ?? 0) <= 0) return false
    void writer.write(encoder.encode(text)).catch(() => {
      if (writer === this.writer) this.failed('quic')
    })
    return true
  }
  private packet(packet: Packet, from: number, path: Path) {
    if (packet.generation !== this.generation || !this.members.includes(from) || from === this.seat)
      return
    if (packet.kind === 'input' && packet.input && this.path === path)
      this.input(from, packet.input)
    if (packet.kind === 'probe')
      this.write({ kind: 'echo', nonce: packet.nonce, generation: this.generation })
    if (packet.kind === 'echo' && packet.nonce === this.nonce && !this.echoes.has(from)) {
      this.echoes.add(from)
      if (this.echoes.size === this.members.length - 1) {
        this.callbacks.onLatency?.(Date.now() - this.ping, path)
        if (this.path === path) this.deadline = Date.now() + this.info.probe_ms * 2
        else if (!this.voted) {
          this.voted = true
          void this.exchange({ ready: path }).catch(() => {
            if (this.attempt === path) this.voted = false
          })
        }
      }
    }
  }
  private async quic() {
    const generation = this.generation
    if (!globalThis.WebTransport) throw Error('unavailable')
    const { ticket } = await this.exchange({ ticket: true })
    if (!ticket || this.attempt !== 'quic' || generation !== this.generation)
      throw Error('obsolete')
    const hash = this.callbacks.certificateHash
    const wt = (this.wt = new WebTransport(this.info.transport, {
      requireUnreliable: true,
      serverCertificateHashes: hash ? [{ algorithm: 'sha-256', value: hash }] : undefined,
    }))
    const end = () => {
      if (this.wt === wt) this.failed('quic')
    }
    void wt.closed.then(end, end)
    await wt.ready
    const stream = await wt.createBidirectionalStream()
    const tx = stream.writable.getWriter()
    const bytes = encoder.encode(ticket)
    const frame = new Uint8Array(bytes.length + 2)
    new DataView(frame.buffer).setUint16(0, bytes.length)
    frame.set(bytes, 2)
    await tx.write(frame)
    await tx.close()
    const { value } = await stream.readable.getReader().read()
    if (this.wt !== wt || value?.[0] !== 49) throw Error('auth failed')
    this.writer = wt.datagrams.writable.getWriter()
    const reader = wt.datagrams.readable.getReader()
    const decoder = new TextDecoder()
    while (this.wt === wt) {
      const { value, done } = await reader.read()
      if (done) break
      const d = JSON.parse(decoder.decode(value)) as Packet
      this.packet(d, d.from!, 'quic')
    }
    end()
  }
  private async direct() {
    const pc = (this.pc = new RTCPeerConnection({
      iceServers: this.info.stun.map((urls) => ({ urls })),
    }))
    const bind = (channel: RTCDataChannel) => {
      if (
        this.pc !== pc ||
        this.channel ||
        channel.label !== 'qm-input' ||
        channel.ordered ||
        channel.maxRetransmits !== 0
      ) {
        channel.close()
        return
      }
      this.channel = channel
      channel.onclose = channel.onerror = () => {
        if (this.pc === pc) this.failed('direct')
      }
      channel.onmessage = (e) => {
        if (this.pc !== pc || typeof e.data !== 'string' || e.data.length > this.info.frame_bytes)
          return
        try {
          this.packet(JSON.parse(e.data), 1 - this.seat!, 'direct')
        } catch {}
      }
    }
    pc.onconnectionstatechange = () => {
      if (this.pc === pc && ['failed', 'disconnected', 'closed'].includes(pc.connectionState))
        this.failed('direct')
    }
    if (this.seat === 0) {
      bind(pc.createDataChannel('qm-input', { ordered: false, maxRetransmits: 0 }))
      await this.describe(pc)
    } else pc.ondatachannel = (e) => bind(e.channel)
  }
  private async describe(pc: RTCPeerConnection) {
    await pc.setLocalDescription()
    if (pc.iceGatheringState !== 'complete')
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, this.info.probe_ms)
        pc.onicegatheringstatechange = () => {
          if (pc.iceGatheringState === 'complete') {
            clearTimeout(timer)
            resolve()
          }
        }
      })
    if (pc === this.pc) await this.exchange({ signal: pc.localDescription })
  }
  private async signal(pc: RTCPeerConnection, s: RTCSessionDescriptionInit) {
    if ((this.seat === 0 ? 'answer' : 'offer') !== s.type || pc.remoteDescription) return
    await pc.setRemoteDescription(s)
    if (s.type === 'offer' && pc === this.pc) await this.describe(pc)
  }
}
