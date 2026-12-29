//! Path state is owned by the authenticated seat. Only RTC spans two seats.
use super::*;

pub(super) struct Link {
    pub id: String,
    pub deadline: u64,
    challenge: Option<(String, u64)>,
}

#[derive(Default)]
pub(super) struct Transport {
    pub generation: u64,
    pub path: Path,
    pub ticket: Option<Pass>,
    pub link: Option<Link>,
    pub direct_until: u64,
    pub relay_failed: bool,
    pub failure: Option<Failure>,
    pub sample: Option<Sample>,
    pub traffic: Traffic,
}

#[derive(Default, serde::Serialize)]
pub(super) struct Traffic {
    pub rx_messages: u64,
    pub tx_messages: u64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

impl Transport {
    pub fn linked(&self, id: &str) -> bool {
        self.link.as_ref().is_some_and(|l| l.id == id)
    }

    fn change(&mut self, path: Path) {
        self.generation += 1;
        self.path = path;
        self.sample = None;
        self.ticket = None;
        self.direct_until = 0;
        if path != Path::Quic {
            self.link = None;
        }
    }

    pub fn fallback(&mut self, failure: Option<Failure>) {
        self.relay_failed = failure.is_some();
        self.failure = failure;
        self.change(Path::Https);
    }

    fn confirm(&mut self, proof: &str, t: u64, l: &Limits) -> Result<()> {
        let link = self.link.as_mut().ok_or(Stale)?;
        if !link
            .challenge
            .as_ref()
            .is_some_and(|(value, sent)| value == proof && sent + l.probe_ms >= t)
        {
            return Err(Stale);
        }
        link.challenge = None;
        link.deadline = t + l.probe_ms * 2;
        Ok(())
    }
}

impl Room {
    pub fn membership(&mut self, reason: &'static str) {
        self.reason = reason;
        self.generation += 1;
        for p in self.players.values_mut() {
            p.inputs.clear();
            p.signal = None;
            p.route.direct_until = 0;
            if p.route.path == Path::Direct {
                p.route.fallback(None);
            }
            if let Some(link) = &mut p.route.link {
                link.challenge = None;
            }
        }
        self.wake();
    }

    pub fn direct_allowed(&self, policy: Policy) -> bool {
        self.capacity == 2
            && self.players.len() == 2
            && match policy {
                Policy::DirectFirst => true,
                Policy::RelayFirst => self
                    .players
                    .values()
                    .all(|p| p.route.relay_failed && p.route.path != Path::Quic),
                _ => false,
            }
    }

    pub fn negotiate(
        &mut self,
        s: Seat,
        x: &Exchange,
        policy: Policy,
        t: u64,
        l: &Limits,
    ) -> Result<()> {
        let allowed = self.direct_allowed(policy);
        let p = self.players.get_mut(&s).unwrap();
        let route = &mut p.route;
        if let Some(sample) = x.sample {
            route.sample = Some(sample);
        }
        if let Some(signal) = &x.signal {
            if !allowed
                || route.path == Path::Direct
                || signal.get("type").and_then(Value::as_str)
                    != Some(if s == 0 { "offer" } else { "answer" })
                || !signal["sdp"].is_string()
            {
                return Err(Denied);
            }
            let peer = self.players.get_mut(&(1 - s)).unwrap();
            peer.signal = Some(signal.clone());
            peer.wake();
            return Ok(());
        }
        match x.ready {
            Some(Path::Direct) => {
                if !allowed || route.path == Path::Direct {
                    return Err(Denied);
                }
                route.direct_until = t + l.transition_ms;
                if self.players.values().all(|q| q.route.direct_until > t) {
                    for q in self.players.values_mut() {
                        q.route.change(Path::Direct);
                        q.signal = None;
                        q.wake();
                    }
                }
            }
            Some(Path::Quic) => {
                if policy == Policy::Https || route.path != Path::Https {
                    return Err(Denied);
                }
                route.confirm(x.proof.as_deref().ok_or(Denied)?, t, l)?;
                route.change(Path::Quic);
                route.relay_failed = false;
                p.wake();
            }
            Some(Path::Https) if route.path == Path::Direct => {
                for q in self.players.values_mut() {
                    q.route.fallback(None);
                    q.route.failure = Some(x.failure.unwrap_or(Failure::DirectClosed));
                    q.signal = None;
                    q.wake();
                }
            }
            Some(Path::Https) => {
                route.fallback(x.failure);
                p.wake();
            }
            None => {
                if let Some(reason) = x.failure {
                    route.failure = Some(reason);
                    route.direct_until = 0;
                }
            }
        }
        if allowed != self.direct_allowed(policy) {
            self.wake();
        }
        Ok(())
    }

    // Both ingress paths commit the same per-sender high water mark, then
    // choose one delivery mechanism per recipient under the same lock.
    pub fn route_input(&mut self, s: Seat, input: Input) -> Result<Vec<Relay>> {
        let sender = self.players.get_mut(&s).unwrap();
        if !newer(input.seq, sender.last_input) {
            return Err(Stale);
        }
        sender.last_input = input.seq;
        let member = sender.auth.member.clone();
        let generation = self.generation;
        let mut sends = Vec::new();
        for (&seat, q) in &mut self.players {
            if seat == s {
                continue;
            }
            match q.route.path {
                Path::Https => {
                    q.inputs.insert(
                        s,
                        Frame {
                            generation,
                            from: s,
                            member: member.clone(),
                            input: input.clone(),
                        },
                    );
                    q.wake();
                }
                Path::Quic => {
                    if let Some(link) = &q.route.link {
                        sends.push(Relay {
                            target: link.id.clone(),
                            packet: Downlink::Input {
                                generation,
                                transport_generation: q.route.generation,
                                from: s,
                                member: member.clone(),
                                input: input.clone(),
                            },
                        });
                    }
                }
                Path::Direct => unreachable!("RTC is a pair"),
            }
        }
        Ok(sends)
    }
}

impl Core {
    pub fn attach(&mut self, ticket: &str, origin: &str, t: u64) -> Result<()> {
        let (k, s) = self.identify(Bearer::Ticket(ticket), origin, t)?;
        let r = self.rooms.get_mut(&k).ok_or(Denied)?;
        let p = r.players.get_mut(&s).ok_or(Denied)?;
        if p.route.path != Path::Https {
            return Err(Denied);
        }
        p.route.ticket = None;
        // An attachment is only a candidate. Do not drain HTTPS or RTC state.
        p.route.link = Some(Link {
            id: ticket.into(),
            deadline: t + self.limits.transition_ms,
            challenge: None,
        });
        Ok(())
    }

    pub fn linked(&self, link: &str, t: u64) -> bool {
        let Ok((k, s)) = locate(link) else {
            return false;
        };
        self.rooms
            .get(&k)
            .and_then(|r| r.players.get(&s))
            .is_some_and(|p| p.route.linked(link) && p.active(t, &self.limits))
    }

    // Enforce the heartbeat deadline even with no incoming traffic and a
    // cleanup interval longer than the lifetime of an active link.
    pub fn check_link(&mut self, link: &str, t: u64) -> bool {
        let Ok((k, s)) = locate(link) else {
            return false;
        };
        let Some(r) = self.rooms.get_mut(&k) else {
            return false;
        };
        r.sweep(t, &self.limits);
        r.players.get(&s).is_some_and(|p| p.route.linked(link))
    }

    pub fn detach(&mut self, link: &str) {
        if let Ok((k, s)) = locate(link)
            && let Some(r) = self.rooms.get_mut(&k)
            && let Some(p) = r.players.get_mut(&s)
            && p.route.linked(link)
        {
            p.route.fallback(Some(Failure::RelayClosed));
            r.wake();
        }
    }

    pub fn relay(&mut self, link: &str, d: Datagram, t: u64) -> Result<Vec<Relay>> {
        let (k, s) = locate(link)?;
        let r = self.rooms.get_mut(&k).ok_or(Denied)?;
        r.sweep(t, &self.limits);
        let p = r
            .players
            .get_mut(&s)
            .filter(|p| p.route.linked(link))
            .ok_or(Denied)?;
        let route = &mut p.route;
        let current = |g, tg| g == r.generation && tg == route.generation;
        match d {
            Datagram::Input {
                generation,
                transport_generation,
                input,
            } if current(generation, transport_generation) && route.path == Path::Quic => {
                if size(&input) > self.limits.frame_bytes - 128 {
                    return Err(TooLarge);
                }
                r.route_input(s, input)
            }
            Datagram::Probe {
                generation,
                transport_generation,
                nonce,
            } if current(generation, transport_generation) && valid_id(&nonce) => {
                let challenge = random_id();
                route.link.as_mut().unwrap().challenge = Some((challenge.clone(), t));
                Ok(vec![Relay {
                    target: link.into(),
                    packet: Downlink::Echo {
                        generation,
                        transport_generation,
                        nonce,
                        challenge,
                    },
                }])
            }
            Datagram::Echo {
                generation,
                transport_generation,
                challenge,
            } if current(generation, transport_generation) && route.path == Path::Quic => {
                route.confirm(&challenge, t, &self.limits)?;
                Ok(vec![])
            }
            _ => Err(Stale),
        }
    }

    /// Account only authenticated application messages. No token or payload
    /// leaves this lookup, including when an old poll completes after resume.
    pub fn traffic(&mut self, token: &str, bytes: usize, outbound: bool) {
        if let Ok((k, s)) = locate(token)
            && let Some(p) = self.rooms.get_mut(&k).and_then(|r| r.players.get_mut(&s))
            && (p.auth.session == token || p.route.linked(token))
        {
            let m = &mut p.route.traffic;
            if outbound {
                m.tx_bytes += bytes as u64;
                m.tx_messages += 1;
            } else {
                m.rx_bytes += bytes as u64;
                m.rx_messages += 1;
            }
        }
    }
}
