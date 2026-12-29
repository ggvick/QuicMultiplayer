export type Path = 'https' | 'quic' | 'direct'
export type Status = 'online' | 'transport-failed' | 'qm-unreachable' | 'expired' | 'disconnected'
export interface Callbacks {
  onPath?: (path: Path, generation: number, transportGeneration: number) => void
  onStatus?: (status: Status) => void
  onInput?: (from: number, data: unknown, sequence: number) => void
  onEvent?: (from: number, data: unknown, cursor: number) => void
  onLatency?: (milliseconds: number, path: Path) => void
  /** Optional short-lived WebTransport certificate pin for local development. */
  certificateHash?: ArrayBuffer
}
type Fast = Exclude<Path, 'https'>
const sampleCounters = () => ({ sent: 0, lost: 0, rtt_ms: 0, peer_rx_bytes: 0, peer_tx_bytes: 0 })
type Failure =
  | 'unsupported'
  | 'handshake'
  | 'datagram_setup'
  | 'relay_closed'
  | 'probe_timeout'
  | 'heartbeat_timeout'
  | 'direct_failed'
  | 'direct_closed'
type Probe = { deadline: number; ping: number; nonce: string; voted: boolean }
type Info = {
  version: number
  relay_retry_ms: number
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
  transport_generation: number
  direct_allowed: boolean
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
  transport_generation?: number
  challenge?: string
  nonce?: string
  from?: number
  input?: Message
}
const delay = (ms: number) => new Promise<void>((r) => setTimeout(r, ms))
const encoder = new TextEncoder()
export type DatagramFailure =
  'Reliable only' | 'No readable' | 'No writable' | 'Reader init' | 'Writer init'

// Keep this module standalone for games serving the compiled SDK as one file.
// The shipped DOM typings still describe only the older datagram interface.
function releaseDatagrams(
  reader?: ReadableStreamDefaultReader<Uint8Array>,
  writer?: WritableStreamDefaultWriter<Uint8Array>,
) {
  // Stop pending reads and discard stale inputs. Never wait on a dead network
  // before releasing the stream locks or trying the next transport.
  if (reader) {
    try {
      void reader.cancel().catch(() => {})
    } catch {}
    reader.releaseLock()
  }
  if (writer) {
    try {
      void writer.abort().catch(() => {})
    } catch {}
    writer.releaseLock()
  }
}

function openDatagrams(wt: WebTransport & { reliability?: string }) {
  let failure: DatagramFailure = 'No readable'
  let reader: ReadableStreamDefaultReader<Uint8Array> | undefined
  try {
    if (wt.reliability === 'reliable-only') return { error: 'Reliable only' as const }
    const datagrams = wt.datagrams as WebTransportDatagramDuplexStream & {
      createWritable?: () => WritableStream<Uint8Array>
      incomingMaxBufferedDatagrams?: number
      outgoingMaxBufferedDatagrams?: number
    }
    const readable = datagrams?.readable
    if (typeof readable?.getReader !== 'function') return { error: failure }
    for (const [direction, limit] of [
      ['incoming', 16],
      ['outgoing', 3],
    ] as const) {
      const size = `${direction}MaxBufferedDatagrams` as const
      const legacy = `${direction}HighWaterMark` as const
      try {
        if (size in datagrams) datagrams[size] = limit
        else if (legacy in datagrams) datagrams[legacy] = limit
      } catch {
        /* Buffer hints are optional. */
      }
    }
    failure = 'Writer init'
    const modern = typeof datagrams.createWritable === 'function'
    const writable = modern ? datagrams.createWritable!() : datagrams.writable
    if (typeof writable?.getWriter !== 'function') return { error: 'No writable' as const }
    failure = 'Reader init'
    reader = readable.getReader()
    failure = 'Writer init'
    const writer = writable.getWriter()
    return { reader, writer, api: modern ? 'createWritable' : 'writable' }
  } catch {
    releaseDatagrams(reader)
    return { error: failure }
  }
}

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
  private resuming = false
  private status?: Status
  private transportGeneration = 0
  private directAllowed = false
  private triedDirect = false
  private retryAt = 0
  private dropping = false
  private relay?: Probe
  private rtc?: Probe
  private sampling = false
  private lastSample = 0
  private sample = sampleCounters()
  private quicEnabled = true
  private pc?: RTCPeerConnection
  private channel?: RTCDataChannel
  private wt?: WebTransport
  private reader?: ReadableStreamDefaultReader<Uint8Array>
  private writer?: WritableStreamDefaultWriter<Uint8Array>
  private datagramError?: DatagramFailure
  private timer?: ReturnType<typeof setInterval>
  private stop = new AbortController()
  constructor(
    readonly url: string,
    private callbacks: Callbacks = {},
  ) {
    if (!url.startsWith('https://') || !URL.canParse(url) || new URL(url).origin !== url)
      throw Error('Expected a canonical HTTPS origin')
  }
  get membershipGeneration() {
    return this.generation
  }
  get pathGeneration() {
    return this.transportGeneration
  }
  /** Controls this seat's relay only. The game policy still governs RTC. */
  setQuicEnabled(enabled: boolean) {
    this.quicEnabled = enabled
    if (enabled) this.retryAt = 0
    this.negotiate()
  }
  get activePath() {
    return this.path
  }
  /** Sanitized reason for a failed datagram setup, cleared at the next QUIC attempt. */
  get lastDatagramError() {
    return this.datagramError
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
    const r = await fetch(this.url + '/v2/' + route, {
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
  private async discover() {
    const info = await this.request<Info>('info')
    if (info.version !== 2) throw Error('QM protocol v2 required')
    this.info = info
  }
  async connect(grant: string) {
    if (this.#auth) throw Error('already connected')
    this.datagramError = undefined
    await this.discover()
    this.ack = this.eventSeq = this.inputSeq = 0
    this.pending = []
    this.latest = undefined
    this.start(await this.request<Session>('sessions', { grant }))
  }
  async resume(resume = this.resumeCredential) {
    if (!resume) throw Error('missing resume credential')
    if (this.resuming) throw Error('resume in progress')
    this.resuming = true
    try {
      await this.discover()
      const auth = await this.request<Session>('resume', { resume })
      const same = auth.member === this.#auth?.member
      if (!same) {
        this.ack = this.eventSeq = this.inputSeq = 0
        this.pending = []
        this.latest = undefined
      }
      this.start(auth, same)
    } finally {
      this.resuming = false
    }
  }
  private start(auth: Session, keepSources = false) {
    this.reset()
    this.#auth = auth
    this.generation = this.transportGeneration = this.retryAt = 0
    this.sampling = this.dropping = this.directAllowed = false
    this.timer = setInterval(() => this.tick(), Math.min(250, this.info.heartbeat_ms / 2))
    this.path = 'https'
    if (!keepSources) {
      this.received.clear()
      this.sources = {}
    }
    this.sample = sampleCounters()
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
    clearInterval(this.timer)
    this.closeDirect()
    this.closeRelay()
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
      // The server revokes the old session before the resume response
      // reaches this browser. Its old poll must not abort that response.
      if (this.resuming) return
      this.reset()
      this.#auth = undefined
      this.report('expired')
    } else if (!(error instanceof QMError) || error.status >= 500) this.report('qm-unreachable')
  }
  private async exchange(extra: object, wait = false) {
    if (!this.#auth) throw Error('disconnected')
    const epoch = this.epoch
    const start = performance.now()
    const sample = this.sample
    const measure = !wait && this.path === 'https'
    let r: Snapshot
    try {
      r = await this.request<Snapshot>(
        'exchange',
        {
          session: this.#auth.session,
          ack: this.ack,
          generation: this.generation,
          transport_generation: this.transportGeneration,
          sample: this.path !== 'quic' && sample.sent ? sample : undefined,
          wait,
          ...extra,
        },
        wait,
      )
    } catch (e) {
      if (measure && !(e instanceof QMError)) {
        sample.sent++
        sample.lost++
      }
      throw e
    }
    if (epoch !== this.epoch) throw Error('obsolete session')
    if (this.status === 'qm-unreachable') this.report('online')
    if (measure && sample === this.sample) {
      sample.sent++
      sample.rtt_ms = Math.round(performance.now() - start)
      this.lastSample = performance.now()
      this.callbacks.onLatency?.(sample.rtt_ms, 'https')
    }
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
    if (!Number.isSafeInteger(this.eventSeq + 1)) throw Error('event sequence exhausted')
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
    if (!Number.isSafeInteger(this.inputSeq + 1)) throw Error('input sequence exhausted')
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
    if (this.sending || !this.#auth || !this.generation) return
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
    // Reliable cursors survive both types of generation change and concurrent
    // responses. Only apply route metadata that can still be current.
    this.eventSeq = Math.max(this.eventSeq, r.accepted)
    this.pending = this.pending.filter((m) => m.seq > r.accepted)
    for (const e of r.events)
      if (e.cursor > this.ack) {
        this.ack = e.cursor
        this.callbacks.onEvent?.(e.from, e.event.data, e.cursor)
      }
    if (r.generation < this.generation) return
    if (r.transport_generation < this.transportGeneration) {
      // QM takes a queued offer/answer once. A QUIC commit can overtake that
      // response without replacing the RTC pair. Only carry the signal across
      // this one upgrade, never the old route, readiness, ticket or inputs.
      if (
        r.generation === this.generation &&
        r.transport_generation + 1 === this.transportGeneration &&
        r.path === 'https' &&
        this.path === 'quic' &&
        this.#auth?.policy === 'direct_first' &&
        r.direct_allowed &&
        this.directAllowed
      )
        this.acceptSignal(r.signal)
      return
    }
    const membership = this.generation !== r.generation
    const changed = this.transportGeneration !== r.transport_generation
    const old = this.path
    this.generation = r.generation
    this.transportGeneration = r.transport_generation
    this.path = r.path
    this.directAllowed = r.direct_allowed
    if (membership) {
      this.closeDirect()
      this.triedDirect = false
      this.members = r.members
      for (const seat of this.received.keys()) {
        if (this.sources[seat] !== r.sources[seat]) this.received.delete(seat)
      }
      this.sources = r.sources
      // A live relay is independent of who else joined or resumed.
      if (this.relay) {
        this.relay.nonce = ''
        this.relay.ping = 0
      }
    }
    if (changed) {
      this.dropping = false
      if (r.path === 'direct') this.closeRelay()
      if (r.path === 'https') {
        if (old === 'direct') this.closeDirect()
        if (this.relay || old === 'quic') {
          this.closeRelay()
          this.retryAt = performance.now() + this.info.relay_retry_ms
        }
      }
      const active = this.activeProbe()
      if (active) {
        active.deadline = performance.now() + 2 * this.info.probe_ms
        active.nonce = ''
        active.ping = 0
        this.report('online')
      } else if (this.path !== 'https') {
        this.fallback(this.path === 'direct' ? 'direct_closed' : 'relay_closed')
      }
      if (this.rtc && r.path !== 'direct') this.rtc.voted = false
      this.sample = sampleCounters()
    }
    if (membership || changed) {
      this.callbacks.onPath?.(r.path, r.generation, this.transportGeneration)
      void this.flush()
    }
    this.negotiate()
    this.acceptSignal(r.signal)
    // The commit response may contain the last queued HTTPS sample.
    for (const f of r.inputs) if (f.generation === this.generation) this.input(f.from, f.input)
  }
  private acceptSignal(signal: Snapshot['signal']) {
    const pc = this.pc
    if (signal && pc && this.path !== 'direct')
      void this.signal(pc, signal).catch(() => {
        if (this.pc === pc) this.failed('direct')
      })
  }
  private input(from: number, input: Message) {
    if (
      from === this.seat ||
      !this.members.includes(from) ||
      !newer(input.seq, this.received.get(from) ?? 0)
    )
      return
    this.received.set(from, input.seq)
    this.callbacks.onInput?.(from, input.data, input.seq)
  }
  private closeDirect() {
    const pc = this.pc
    this.rtc = undefined
    this.pc = undefined
    this.channel = undefined
    pc?.close()
  }
  private closeRelay() {
    const wt = this.wt
    this.relay = undefined
    this.wt = undefined
    releaseDatagrams(this.reader, this.writer)
    this.reader = undefined
    this.writer = undefined
    try {
      wt?.close()
    } catch {}
  }
  private activeProbe() {
    return this.path === 'direct' ? this.rtc : this.path === 'quic' ? this.relay : undefined
  }
  private fallback(failure?: Failure) {
    if (this.dropping) return
    this.dropping = true
    const epoch = this.epoch,
      transport = this.transportGeneration
    const retry = async () => {
      while (epoch === this.epoch && transport === this.transportGeneration) {
        try {
          await this.exchange({ ready: 'https', failure })
        } catch (e) {
          if (epoch === this.epoch) this.failure(e)
        }
        await delay(this.info.heartbeat_ms)
      }
    }
    void retry()
  }
  private failed(p: Fast, reason?: Failure) {
    if (p === 'direct') {
      if (!this.rtc) return
      this.closeDirect()
      this.report('transport-failed')
      if (this.path === 'direct') this.fallback(reason ?? 'direct_closed')
      else {
        void this.exchange({ failure: 'direct_failed' }).catch(() => {})
        this.negotiate()
      }
    } else {
      if (!this.relay) return
      reason ??= !globalThis.WebTransport
        ? 'unsupported'
        : this.datagramError
          ? 'datagram_setup'
          : this.writer
            ? 'relay_closed'
            : 'handshake'
      this.closeRelay()
      this.retryAt = performance.now() + this.info.relay_retry_ms
      this.report('transport-failed')
      if (this.path !== 'direct') this.fallback(reason)
    }
  }
  private negotiate() {
    if (!this.#auth || !this.generation || this.path === 'direct' || this.dropping) return
    if (!this.quicEnabled && this.relay) {
      this.fallback()
      return
    }
    if (!this.directAllowed && this.rtc) this.closeDirect()
    if (this.directAllowed && !this.triedDirect) {
      this.triedDirect = true
      const attempt = (this.rtc = this.probe())
      void this.direct().catch(() => {
        if (this.rtc === attempt) this.failed('direct')
      })
    }
    if (
      this.path !== 'https' ||
      // A direct-first room can probe both candidates while HTTPS carries inputs.
      // In relay-first rooms give the server-authorized RTC fallback its turn.
      (this.rtc && this.#auth.policy !== 'direct_first') ||
      this.relay ||
      !this.quicEnabled ||
      this.#auth.policy === 'https' ||
      performance.now() < this.retryAt
    )
      return
    const attempt = (this.relay = this.probe())
    void this.quic(attempt).catch(() => {
      if (this.relay === attempt) this.failed('quic')
    })
  }
  private probe(): Probe {
    return {
      deadline: performance.now() + this.info.transition_ms,
      ping: 0,
      nonce: '',
      voted: false,
    }
  }
  private tick() {
    this.negotiate()
    const now = performance.now()
    for (const path of ['direct', 'quic'] as const) {
      const probe = path === 'direct' ? this.rtc : this.relay
      if (!probe) continue
      if (now > probe.deadline) {
        this.failed(
          path,
          this.path === path
            ? 'heartbeat_timeout'
            : path === 'direct'
              ? 'direct_failed'
              : this.writer
                ? 'probe_timeout'
                : 'handshake',
        )
        continue
      }
      if (
        (path === 'direct' ? this.channel?.readyState !== 'open' : !this.writer) ||
        (path === 'quic' && probe.voted && this.path !== 'quic') ||
        (probe.ping && now - probe.ping < this.info.heartbeat_ms)
      )
        continue
      if (this.path === 'direct' && path === 'direct') {
        if (probe.nonce) this.sample.lost++
        this.sample.sent++
      }
      probe.ping = now
      probe.nonce = crypto.randomUUID()
      this.write({ kind: 'probe', nonce: probe.nonce, generation: this.generation }, path)
    }
    // Measure idle HTTPS and publish direct heartbeat samples without
    // including long-poll wait time in the reported latency.
    if (
      this.generation &&
      this.path !== 'quic' &&
      !this.sampling &&
      now - this.lastSample >= Math.max(1000, this.info.heartbeat_ms)
    ) {
      const epoch = this.epoch
      this.sampling = true
      this.lastSample = now
      void this.exchange({})
        .catch(() => {})
        .finally(() => {
          if (epoch === this.epoch) this.sampling = false
        })
    }
  }
  private write(packet: Packet, path = this.path) {
    if (path === 'direct' && this.channel?.readyState === 'open') {
      if (this.channel.bufferedAmount > this.info.frame_bytes * 2) return false
      try {
        const text = JSON.stringify(packet)
        this.channel.send(text)
        if (this.path === 'direct') this.sample.peer_tx_bytes += encoder.encode(text).length
        return true
      } catch {
        return false
      }
    }
    const writer = this.writer
    if (
      path !== 'quic' ||
      !writer ||
      writer.desiredSize == null ||
      writer.desiredSize <= (packet.kind === 'input' ? 0 : -2)
    )
      return false
    const text = JSON.stringify({ ...packet, transport_generation: this.transportGeneration })
    void writer.write(encoder.encode(text)).catch(() => {
      if (writer === this.writer) this.failed('quic')
    })
    return true
  }
  private packet(packet: Packet, from: number, path: Fast) {
    if (
      packet.generation !== this.generation ||
      (path === 'quic' && packet.transport_generation !== this.transportGeneration)
    )
      return
    if (packet.kind === 'input' && packet.input && this.path === path)
      this.input(from, packet.input)
    if (
      packet.kind === 'probe' &&
      path === 'direct' &&
      typeof packet.nonce === 'string' &&
      packet.nonce.length <= 96
    )
      this.write({ kind: 'echo', nonce: packet.nonce, generation: this.generation }, path)
    const probe = path === 'quic' ? this.relay : this.rtc
    if (packet.kind !== 'echo' || !probe?.nonce || packet.nonce !== probe.nonce) return
    probe.nonce = ''
    const rtt = performance.now() - probe.ping
    this.callbacks.onLatency?.(rtt, path)
    if (this.path === path) {
      probe.deadline = performance.now() + this.info.probe_ms * 2
      if (path === 'quic')
        this.write({ kind: 'echo', generation: this.generation, challenge: packet.challenge }, path)
      else this.sample.rtt_ms = Math.round(rtt)
    } else if (!probe.voted) {
      probe.voted = true
      void this.exchange({ ready: path, proof: path === 'quic' ? packet.challenge : undefined })
        .catch(() => {
          probe.voted = false
        })
        .finally(() => {
          if (path === 'quic' && this.path !== 'quic') probe.voted = false
        })
    }
  }
  private async quic(attempt: Probe) {
    this.datagramError = undefined
    if (!globalThis.WebTransport) throw Error('unavailable')
    const { ticket } = await this.exchange({ ticket: true })
    if (!ticket || this.relay !== attempt) throw Error('obsolete')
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
    if (this.wt !== wt) return
    const stream = await wt.createBidirectionalStream()
    if (this.wt !== wt) return
    const tx = stream.writable.getWriter()
    const bytes = encoder.encode(ticket)
    const frame = new Uint8Array(bytes.length + 2)
    new DataView(frame.buffer).setUint16(0, bytes.length)
    frame.set(bytes, 2)
    try {
      await tx.write(frame)
      await tx.close()
    } finally {
      tx.releaseLock()
    }
    if (this.wt !== wt) return
    const rx = stream.readable.getReader()
    try {
      const { value } = await rx.read()
      if (this.wt !== wt) return
      if (value?.length !== 1 || value[0] !== 49) throw Error('auth failed')
    } finally {
      rx.releaseLock()
    }
    const streams = openDatagrams(wt)
    if (streams.error) {
      this.datagramError = streams.error
      throw Error(streams.error)
    }
    const reader = (this.reader = streams.reader)
    this.writer = streams.writer
    const decoder = new TextDecoder()
    while (this.wt === wt) {
      const { value, done } = await reader.read()
      if (done || this.wt !== wt) break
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
          const size = encoder.encode(e.data).length
          if (size > this.info.frame_bytes) return
          if (this.path === 'direct') this.sample.peer_rx_bytes += size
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
    const transport = this.transportGeneration
    if (pc === this.pc) await this.exchange({ signal: pc.localDescription })
    // A parallel solo relay may have committed during ICE gathering.
    if (pc === this.pc && this.path !== 'direct' && transport !== this.transportGeneration)
      await this.exchange({ signal: pc.localDescription })
  }
  private async signal(pc: RTCPeerConnection, s: RTCSessionDescriptionInit) {
    if ((this.seat === 0 ? 'answer' : 'offer') !== s.type || pc.remoteDescription) return
    await pc.setRemoteDescription(s)
    if (s.type === 'offer' && pc === this.pc) await this.describe(pc)
  }
}
