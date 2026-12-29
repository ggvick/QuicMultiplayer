//! Synchronous room transactions. The service holds one lock per transaction,
//! never across an await. Times supplied by the host are Unix milliseconds.
mod limits;
mod observe;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
pub use limits::*;
use qm_protocol::{Error::*, *};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};

pub fn random_id() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 24]>())
}
pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}
type RoomKey = (String, String);
type Seat = u16;

struct Pass {
    value: String,
    until: u64,
    origin: String,
}
struct Player {
    poll: Arc<Semaphore>,
    auth: Credentials,
    origin: String,
    last: u64,
    ticket: Option<Pass>,
    link: Option<String>,
    accepted: u64,
    cursor: u64,
    delivered: u64,
    events: VecDeque<Delivery>,
    input_epoch: u64,
    last_input: u64,
    inputs: HashMap<Seat, Frame>,
    signal: Option<Value>,
    vote: Option<(Path, u64)>,
    probe: String,
    echoes: HashSet<Seat>,
    probed: u64,
}
impl Player {
    fn active(&self, t: u64, l: &Limits) -> bool {
        self.auth.expires > t && self.last + l.reconnect_s * 1000 > t
    }
    fn reset(&mut self) {
        self.inputs.clear();
        self.signal = None;
        self.reset_probe();
    }
    fn reset_probe(&mut self) {
        self.vote = None;
        self.echoes.clear();
        self.probed = 0;
        self.probe.clear();
    }
}
struct Room {
    reference: u64,
    reason: &'static str,
    reconnects: u64,
    capacity: u16,
    last: u64,
    players: HashMap<Seat, Player>,
    invites: HashMap<Seat, Pass>,
    grants: HashMap<Seat, Pass>,
    generation: u64,
    path: Path,
    notify: watch::Sender<()>,
}
impl Room {
    fn wake(&self) {
        self.notify.send_replace(());
    }
    fn switch(&mut self, path: Path, reason: &'static str) {
        self.reason = reason;
        self.path = path;
        self.generation += 1;
        for p in self.players.values_mut() {
            p.reset();
            p.ticket = None;
        }
        self.wake();
    }
    fn sweep(&mut self, t: u64, l: &Limits) {
        self.invites.retain(|_, v| v.until > t);
        self.grants.retain(|_, v| v.until > t);
        let n = self.players.len();
        self.players.retain(|_, p| p.active(t, l));
        if self.players.len() != n {
            self.last = t;
            self.switch(Path::Https, "inactive seat");
        }
    }
}
#[derive(Default)]
struct Meter {
    count: u64,
    rx: u64,
    tx: u64,
}
#[derive(Default)]
struct Window {
    second: u64,
    sources: HashMap<std::net::IpAddr, u64>,
    games: HashMap<String, Meter>,
    rx: u64,
    tx: u64,
}
type Operation = (Command, Receipt, u64);
pub struct Core {
    pub limits: Limits,
    pub games: HashMap<String, Game>,
    pub boot: String,
    rooms: HashMap<RoomKey, Room>,
    next_reference: u64,
    seen: HashMap<(String, String), u64>,
    ops: HashMap<(String, String), Operation>,
    window: Window,
    last_rate: (u64, u64),
}
pub enum Reply {
    Data(Snapshot),
    Wait(watch::Receiver<()>, OwnedSemaphorePermit),
    Left,
}
pub struct Relay {
    pub targets: Vec<String>,
    pub packet: Downlink,
}
#[derive(Clone, Copy)]
pub enum Bearer<'a> {
    Grant(&'a str),
    Session(&'a str),
    Resume(&'a str),
    Ticket(&'a str),
}
fn locate(token: &str) -> Result<(RoomKey, Seat)> {
    if token.len() > 256 {
        return Err(Denied);
    }
    let mut p = token.split('.');
    let (Some(game), Some(room), Some(seat), Some(_), None) =
        (p.next(), p.next(), p.next(), p.next(), p.next())
    else {
        return Err(Denied);
    };
    Ok((
        (game.into(), room.into()),
        seat.parse().map_err(|_| Denied)?,
    ))
}
fn token(key: &RoomKey, seat: Seat) -> String {
    format!("{}.{}.{seat}.{}", key.0, key.1, random_id())
}
fn authorized<'a>(games: &'a HashMap<String, Game>, id: &str, origin: &str) -> Result<&'a Game> {
    games
        .get(id)
        .filter(|g| g.enabled && g.origins.iter().any(|s| s == origin))
        .ok_or(Denied)
}
impl Core {
    pub fn new(limits: Limits, games: HashMap<String, Game>) -> Self {
        Self {
            limits,
            games,
            boot: random_id(),
            rooms: HashMap::new(),
            next_reference: 0,
            seen: HashMap::new(),
            ops: HashMap::new(),
            window: Window::default(),
            last_rate: (0, 0),
        }
    }
    pub fn counts(&self) -> (usize, usize) {
        (
            self.rooms.len(),
            self.rooms.values().map(|r| r.players.len()).sum(),
        )
    }
    pub fn cleanup(&mut self, t: u64) {
        self.tick(t);
        self.seen.retain(|_, until| *until > t);
        self.ops.retain(|_, (_, _, until)| *until > t);
        self.rooms.retain(|_, r| {
            r.sweep(t, &self.limits);
            !r.players.is_empty()
                || !r.grants.is_empty()
                || !r.invites.is_empty()
                || r.last + self.limits.idle_s * 1000 > t
        });
    }
    fn tick(&mut self, t: u64) {
        if self.window.second < t / 1000 {
            self.last_rate = if self.window.second + 1 == t / 1000 {
                (self.window.rx, self.window.tx)
            } else {
                (0, 0)
            };
            self.window = Window {
                second: t / 1000,
                ..Window::default()
            };
        }
    }
    pub fn ingress(&mut self, bytes: usize, t: u64) -> Result<()> {
        self.tick(t);
        self.window.rx += bytes as u64;
        if self.window.rx > self.limits.inbound_bps {
            return Err(Limited);
        }
        Ok(())
    }
    pub fn source(&mut self, ip: std::net::IpAddr, bytes: usize, t: u64) -> Result<()> {
        self.tick(t);
        let w = &mut self.window;
        let l = &self.limits;
        if w.sources.len() >= l.max_sources as usize && !w.sources.contains_key(&ip) {
            return Err(Limited);
        }
        let n = w.sources.entry(ip).or_default();
        *n += 1;
        w.rx += bytes as u64;
        if *n > l.source_rps + l.burst || w.rx > l.inbound_bps {
            return Err(Limited);
        }
        Ok(())
    }
    pub fn inbound(&mut self, id: &str, bytes: usize, t: u64) -> Result<()> {
        self.tick(t);
        let g = self.games.get(id).filter(|g| g.enabled).ok_or(Denied)?;
        let m = self.window.games.entry(id.into()).or_default();
        m.count += 1;
        m.rx += bytes as u64;
        if m.count > g.quotas.rps.unwrap_or(self.limits.game_rps) + self.limits.burst
            || m.rx > g.quotas.inbound_bps.unwrap_or(self.limits.inbound_bps)
        {
            return Err(Limited);
        }
        Ok(())
    }
    fn identify(&self, proof: Bearer<'_>, origin: &str, t: u64) -> Result<(RoomKey, Seat)> {
        use Bearer::*;
        let token = match proof {
            Grant(v) | Session(v) | Resume(v) | Ticket(v) => v,
        };
        let (key, seat) = locate(token)?;
        authorized(&self.games, &key.0, origin)?;
        let room = self.rooms.get(&key).ok_or(Denied)?;
        let valid_pass = |p: &Pass| p.until > t && p.origin == origin && p.value == token;
        let player = room
            .players
            .get(&seat)
            .filter(|p| p.origin == origin && p.active(t, &self.limits));
        let ok = match proof {
            Grant(_) => room.grants.get(&seat).is_some_and(valid_pass),
            Session(_) => player.is_some_and(|p| p.auth.session == token),
            Resume(_) => player.is_some_and(|p| p.auth.resume == token),
            Ticket(_) => player
                .and_then(|p| p.ticket.as_ref())
                .is_some_and(valid_pass),
        };
        ok.then_some((key, seat)).ok_or(Denied)
    }
    /// Unauthenticated traffic counts against source and global budgets only.
    /// Never attribute a request or its error response using a token prefix alone.
    pub fn charge_bearer(
        &mut self,
        proof: Bearer<'_>,
        origin: &str,
        bytes: usize,
        t: u64,
    ) -> Result<String> {
        let ((id, _), _) = self.identify(proof, origin, t)?;
        self.inbound(&id, bytes, t)?;
        Ok(id)
    }
    pub fn outbound(&mut self, id: &str, bytes: usize, t: u64) -> Result<()> {
        self.tick(t);
        let n = bytes as u64;
        if self.window.tx + n > self.limits.outbound_bps {
            return Err(Limited);
        }
        if let Some(g) = self.games.get(id) {
            let m = self.window.games.entry(id.into()).or_default();
            if m.tx + n > g.quotas.outbound_bps.unwrap_or(self.limits.outbound_bps) {
                return Err(Limited);
            }
            m.tx += n;
        }
        self.window.tx += n;
        Ok(())
    }
    /// Called only after JOSE signature, issuer and audience verification.
    pub fn command(&mut self, c: Claims, t: u64) -> Result<Receipt> {
        let l = &self.limits;
        if c.boot != self.boot || !valid_id(&c.jti) || !valid_id(&c.op) || c.jti == c.op {
            return Err(Denied);
        }
        if c.iat > t / 1000 + l.skew_s
            || c.exp <= t / 1000
            || c.exp <= c.iat
            || c.exp - c.iat > l.command_s
        {
            return Err(Expired);
        }
        let g = self.games.get(&c.iss).filter(|g| g.enabled).ok_or(Denied)?;
        let j = (c.iss.clone(), c.jti);
        if self.seen.contains_key(&j) {
            return Err(Replay);
        }
        if self.seen.len() >= l.max_commands as usize {
            return Err(Limited);
        }
        self.seen.insert(j, c.exp * 1000);
        let op = (c.iss.clone(), c.op);
        if let Some((cmd, receipt, _)) = self.ops.get(&op) {
            return if cmd == &c.command {
                Ok(receipt.clone())
            } else {
                Err(Conflict)
            };
        }
        if self.ops.len() >= l.max_commands as usize {
            return Err(Limited);
        }
        let room = |id: &String| (c.iss.clone(), id.clone());
        let receipt = match &c.command {
            Command::CreateRoom { capacity } => {
                if !(2..=g.players).contains(capacity) {
                    return Err(Invalid);
                }
                if self.rooms.len() >= l.max_rooms as usize
                    || self.rooms.keys().filter(|k| k.0 == c.iss).count()
                        >= g.quotas.rooms.unwrap_or(l.max_rooms) as usize
                {
                    return Err(Full);
                }
                let id = random_id();
                self.next_reference += 1;
                self.rooms.insert(
                    room(&id),
                    Room {
                        reference: self.next_reference,
                        reason: "initial",
                        reconnects: 0,
                        capacity: *capacity,
                        last: t,
                        players: HashMap::new(),
                        invites: HashMap::new(),
                        grants: HashMap::new(),
                        generation: 1,
                        path: Path::Https,
                        notify: watch::channel(()).0,
                    },
                );
                Receipt::Room { room: id }
            }
            Command::CloseRoom { room: id } => {
                self.rooms.remove(&room(id)).ok_or(Denied)?;
                Receipt::Done { ok: true }
            }
            Command::Kick { room: id, seat } => {
                let r = self.rooms.get_mut(&room(id)).ok_or(Denied)?;
                r.invites.remove(seat);
                r.grants.remove(seat);
                if r.players.remove(seat).is_some() {
                    r.switch(Path::Https, "kick");
                }
                Receipt::Done { ok: true }
            }
            Command::Invite { room: id, seat } => {
                let r = self.rooms.get_mut(&room(id)).ok_or(Denied)?;
                r.sweep(t, l);
                if *seat >= r.capacity
                    || r.players.contains_key(seat)
                    || r.grants.contains_key(seat)
                    || r.invites.contains_key(seat)
                {
                    return Err(Conflict);
                }
                let invite = random_id();
                r.invites.insert(
                    *seat,
                    Pass {
                        value: invite.clone(),
                        until: t + l.invite_s * 1000,
                        origin: String::new(),
                    },
                );
                Receipt::Invite { invite }
            }
            Command::JoinRoom {
                room: id,
                seat,
                invite,
                origin,
            } => {
                authorized(&self.games, &c.iss, origin)?;
                let key = room(id);
                let r = self.rooms.get_mut(&key).ok_or(Denied)?;
                r.sweep(t, l);
                if !r.invites.get(seat).is_some_and(|x| x.value == *invite) {
                    return Err(Denied);
                }
                r.invites.remove(seat);
                let grant = token(&key, *seat);
                r.grants.insert(
                    *seat,
                    Pass {
                        value: grant.clone(),
                        until: t + l.grant_s * 1000,
                        origin: origin.clone(),
                    },
                );
                Receipt::Grant { grant }
            }
        };
        self.ops.insert(
            op,
            (
                c.command,
                receipt.clone(),
                t + 1000 * l.invite_s.max(l.command_s + l.skew_s),
            ),
        );
        Ok(receipt)
    }
    pub fn claim(&mut self, grant: &str, origin: &str, t: u64) -> Result<Credentials> {
        let (k, s) = self.identify(Bearer::Grant(grant), origin, t)?;
        let game = &self.games[&k.0];
        let l = &self.limits;
        if self.counts().1 >= l.max_sessions as usize
            || self
                .rooms
                .iter()
                .filter(|(key, _)| key.0 == k.0)
                .map(|(_, r)| r.players.len())
                .sum::<usize>()
                >= game.quotas.sessions.unwrap_or(l.max_sessions) as usize
        {
            return Err(Full);
        }
        let r = self.rooms.get_mut(&k).ok_or(Denied)?;
        if r.players.contains_key(&s) {
            return Err(Denied);
        }
        r.grants.remove(&s);
        let auth = Credentials {
            seat: s,
            room: k.1.clone(),
            session: token(&k, s),
            resume: token(&k, s),
            expires: t + l.session_s * 1000,
            accepted: 0,
            input_seq: 0,
            member: random_id(),
            policy: game.policy,
            capacity: r.capacity,
        };
        r.players.insert(
            s,
            Player {
                poll: Arc::new(Semaphore::new(1)),
                auth: auth.clone(),
                origin: origin.into(),
                last: t,
                ticket: None,
                link: None,
                accepted: 0,
                cursor: 0,
                delivered: 0,
                events: VecDeque::new(),
                input_epoch: r.generation + 1,
                last_input: 0,
                inputs: HashMap::new(),
                signal: None,
                vote: None,
                probe: String::new(),
                echoes: HashSet::new(),
                probed: 0,
            },
        );
        r.switch(Path::Https, "join");
        Ok(auth)
    }
    pub fn resume(&mut self, resume: &str, origin: &str, t: u64) -> Result<Credentials> {
        let (k, s) = self.identify(Bearer::Resume(resume), origin, t)?;
        let r = self.rooms.get_mut(&k).ok_or(Denied)?;
        let p = r.players.get_mut(&s).ok_or(Denied)?;
        p.poll = Arc::new(Semaphore::new(1));
        p.auth.session = token(&k, s);
        p.auth.resume = token(&k, s);
        p.auth.accepted = p.accepted;
        p.auth.input_seq = p.last_input;
        p.input_epoch = r.generation + 1;
        p.last = t;
        p.ticket = None;
        p.link = None;
        let auth = p.auth.clone();
        r.reconnects += 1;
        r.switch(Path::Https, "resume");
        Ok(auth)
    }
    pub fn exchange(&mut self, x: Exchange, origin: &str, t: u64) -> Result<Reply> {
        let controls = [
            x.wait,
            x.leave,
            x.ticket,
            x.signal.is_some(),
            x.ready.is_some(),
        ]
        .into_iter()
        .filter(|yes| *yes)
        .count();
        if controls > 1 || (controls == 1 && (!x.events.is_empty() || x.input.is_some())) {
            return Err(Invalid);
        }
        if x.input
            .as_ref()
            .is_some_and(|input| size(input) > self.limits.frame_bytes - 128)
        {
            return Err(TooLarge);
        }
        let (k, s) = self.identify(Bearer::Session(&x.session), origin, t)?;
        let policy = self.games[&k.0].policy;
        let r = self.rooms.get_mut(&k).ok_or(Denied)?;
        let l = &self.limits;
        r.sweep(t, l);
        let p = r.players.get_mut(&s).ok_or(Denied)?;
        if x.leave {
            r.players.remove(&s);
            r.switch(Path::Https, "leave");
            return Ok(Reply::Left);
        }
        if x.ack > p.delivered {
            return Err(Gap);
        }
        p.last = t;
        p.events.retain(|e| e.cursor > x.ack);
        let mut end = p.accepted;
        if x.events.len() > l.batch as usize {
            return Err(TooLarge);
        }
        for e in &x.events {
            if e.seq <= end {
                continue;
            }
            if e.seq != end + 1 || e.seq > MAX_SEQ {
                return Err(Gap);
            }
            if size(&e.data) > l.event_bytes {
                return Err(TooLarge);
            }
            end = e.seq;
        }
        let member = p.auth.member.clone();
        let start = p.accepted;
        if end > start {
            // A laggard cannot consume another player's queue or block the room.
            let n = r.players.len();
            r.players
                .retain(|seat, q| *seat == s || q.events.len() as u64 + end - start <= l.queue);
            if n != r.players.len() {
                r.switch(Path::Https, "queue overflow")
            }
            for (seat, q) in &mut r.players {
                if *seat == s {
                    q.accepted = end;
                    continue;
                }
                let mut next = start + 1;
                for event in &x.events {
                    if event.seq != next {
                        continue;
                    }
                    next += 1;
                    q.cursor += 1;
                    q.events.push_back(Delivery {
                        cursor: q.cursor,
                        from: s,
                        member: member.clone(),
                        event: event.clone(),
                    });
                }
            }
            r.wake();
        }
        let current = x.generation == r.generation;
        let mut ticket = None;
        if current {
            if x.ticket && policy != Policy::Https && r.path == Path::Https {
                let value = token(&k, s);
                r.players.get_mut(&s).unwrap().ticket = Some(Pass {
                    value: value.clone(),
                    until: t + l.grant_s * 1000,
                    origin: origin.into(),
                });
                ticket = Some(value);
            }
            if let Some(signal) = x.signal {
                if !matches!(policy, Policy::DirectFirst | Policy::RelayFirst)
                    || r.capacity != 2
                    || r.players.len() != 2
                    || r.path != Path::Https
                    || signal.get("type").and_then(Value::as_str)
                        != Some(if s == 0 { "offer" } else { "answer" })
                    || !signal["sdp"].is_string()
                {
                    return Err(Denied);
                }
                for (seat, q) in &mut r.players {
                    if *seat != s {
                        q.signal = Some(signal.clone())
                    }
                }
                r.wake();
            }
            if let Some(input) = x.input
                && r.path == Path::Https
            {
                let p = r.players.get_mut(&s).unwrap();
                if newer(input.seq, p.last_input) {
                    p.last_input = input.seq;
                    for (seat, q) in &mut r.players {
                        if *seat != s {
                            q.inputs.insert(
                                s,
                                Frame {
                                    generation: r.generation,
                                    from: s,
                                    member: member.clone(),
                                    input: input.clone(),
                                },
                            );
                        }
                    }
                    r.wake();
                }
            }
            if let Some(path) = x.ready {
                if path == Path::Https {
                    r.players.get_mut(&s).unwrap().vote = None;
                    if r.path != path {
                        r.switch(path, "peer requested fallback")
                    }
                } else if r.path == Path::Https && r.players.len() > 1 {
                    let p = r.players.get_mut(&s).unwrap();
                    match path {
                        Path::Direct
                            if r.capacity != 2
                                || !matches!(policy, Policy::DirectFirst | Policy::RelayFirst) =>
                        {
                            return Err(Denied);
                        }
                        Path::Quic
                            if policy == Policy::Https
                                || p.link.is_none()
                                || p.probed == 0
                                || p.probed + l.transition_ms < t =>
                        {
                            return Err(Denied);
                        }
                        _ => {}
                    }
                    p.vote = Some((path, t + l.transition_ms));
                    if r.players.values().all(|q| {
                        q.vote.is_some_and(|(v, d)| v == path && d > t)
                            && (path != Path::Quic || q.link.is_some())
                    }) {
                        r.switch(path, "unanimous probes");
                    }
                }
            }
        }
        let members = r.players.keys().copied().collect();
        // Keep input high water marks across path switches. New senders and
        // resumed browsers receive their own sequence space.
        let sources = r
            .players
            .iter()
            .map(|(seat, player)| (*seat, player.input_epoch))
            .collect();
        let p = r.players.get_mut(&s).unwrap();
        if x.wait
            && current
            && p.events.is_empty()
            && p.inputs.is_empty()
            && p.signal.is_none()
            && ticket.is_none()
        {
            return Ok(Reply::Wait(
                r.notify.subscribe(),
                p.poll.clone().try_acquire_owned().map_err(|_| Limited)?,
            ));
        }
        let events: Vec<_> = p.events.iter().take(l.batch as usize).cloned().collect();
        if let Some(e) = events.last() {
            p.delivered = p.delivered.max(e.cursor);
        }
        Ok(Reply::Data(Snapshot {
            generation: r.generation,
            path: r.path,
            members,
            sources,
            events,
            inputs: p.inputs.drain().map(|(_, v)| v).collect(),
            accepted: p.accepted,
            signal: p.signal.take(),
            ticket,
        }))
    }
    pub fn attach(&mut self, ticket: &str, origin: &str, t: u64) -> Result<()> {
        let (k, s) = self.identify(Bearer::Ticket(ticket), origin, t)?;
        let r = self.rooms.get_mut(&k).ok_or(Denied)?;
        let p = r.players.get_mut(&s).ok_or(Denied)?;
        p.ticket = None;
        p.link = Some(ticket.into());
        // Attaching a candidate link does not change generation or path.
        // HTTPS inputs and an in-flight offer/answer must remain deliverable.
        p.reset_probe();
        Ok(())
    }
    pub fn linked(&self, link: &str, t: u64) -> bool {
        let Ok((k, s)) = locate(link) else {
            return false;
        };
        self.rooms
            .get(&k)
            .and_then(|r| r.players.get(&s))
            .is_some_and(|p| p.link.as_deref() == Some(link) && p.active(t, &self.limits))
    }
    pub fn detach(&mut self, link: &str) {
        if let Ok((k, s)) = locate(link)
            && let Some(r) = self.rooms.get_mut(&k)
            && let Some(p) = r.players.get_mut(&s)
            && p.link.as_deref() == Some(link)
        {
            p.link = None;
            p.vote = None;
            if r.path == Path::Quic {
                r.switch(Path::Https, "relay detached")
            }
        }
    }
    pub fn relay(&mut self, link: &str, d: Datagram, t: u64) -> Result<Relay> {
        let (k, s) = locate(link)?;
        let r = self.rooms.get_mut(&k).ok_or(Denied)?;
        r.sweep(t, &self.limits);
        let count = r.players.len();
        let p = r
            .players
            .get_mut(&s)
            .filter(|p| p.link.as_deref() == Some(link))
            .ok_or(Denied)?;
        let gen_id = r.generation;
        let packet = match d {
            Datagram::Input { generation, input }
                if generation == gen_id
                    && r.path == Path::Quic
                    && newer(input.seq, p.last_input) =>
            {
                p.last_input = input.seq;
                Downlink::Input {
                    generation,
                    input,
                    from: s,
                    member: p.auth.member.clone(),
                }
            }
            Datagram::Probe { generation, nonce } if generation == gen_id && valid_id(&nonce) => {
                if p.probe != nonce {
                    p.probe = nonce.clone();
                    p.echoes.clear();
                }
                Downlink::Probe {
                    generation,
                    nonce,
                    from: s,
                }
            }
            Datagram::Echo { generation, nonce } if generation == gen_id && valid_id(&nonce) => {
                let (_, q) = r
                    .players
                    .iter_mut()
                    .find(|(seat, q)| **seat != s && q.probe == nonce)
                    .ok_or(Stale)?;
                q.echoes.insert(s);
                if q.echoes.len() + 1 == count {
                    q.probed = t
                }

                return Ok(Relay {
                    targets: q.link.iter().cloned().collect(),
                    packet: Downlink::Echo {
                        generation,
                        nonce,
                        from: s,
                    },
                });
            }
            _ => return Err(Stale),
        };
        Ok(Relay {
            packet,
            targets: r
                .players
                .iter()
                .filter(|(seat, _)| **seat != s)
                .filter_map(|(_, q)| q.link.clone())
                .collect(),
        })
    }
}
fn size<T: serde::Serialize>(v: &T) -> u64 {
    serde_json::to_vec(v).map_or(u64::MAX, |v| v.len() as u64)
}

#[cfg(test)]
mod tests;
