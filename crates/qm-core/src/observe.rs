use super::*;
use serde_json::json;

impl Core {
    pub fn replace_games(&mut self, games: HashMap<String, Game>) {
        // Retire disabled tenants and incompatible live room policies. Key
        // rotation and quota edits alone leave authorized memberships intact.
        self.rooms.retain(|(game, _), r| {
            games.get(game).is_some_and(|g| {
                g.enabled
                    && g.players >= r.capacity
                    && self
                        .games
                        .get(game)
                        .is_some_and(|old| old.policy == g.policy)
                    && r.players.values().all(|p| g.origins.contains(&p.origin))
            })
        });
        self.ops
            .retain(|(id, _), _| games.get(id).is_some_and(|g| g.enabled));
        self.games = games;
    }
    pub fn summary(
        &self,
        t: u64,
        max: usize,
        stats: impl Fn(&str) -> Option<(u64, u64, u64)>,
    ) -> Value {
        let mut rooms = vec![];
        let mut samples = 0;
        let mut paths = [0u64; 3];
        let mut counts: HashMap<&str, (usize, usize)> = HashMap::new();
        for ((id, _), r) in &self.rooms {
            let c = counts.entry(id).or_default();
            c.0 += 1;
            c.1 += r.players.len();
            for p in r.players.values() {
                paths[match p.route.path {
                    Path::Https => 0,
                    Path::Direct => 1,
                    Path::Quic => 2,
                }] += 1;
            }
            if rooms.len() >= max {
                continue;
            }
            let mut players = Vec::new();
            let mut seats: Vec<_> = r.players.iter().collect();
            seats.sort_unstable_by_key(|(seat, _)| **seat);
            for (seat, p) in seats {
                if samples >= 1024 {
                    break;
                }
                samples += 1;
                let route = &p.route;
                let quic = route.path == Path::Quic;
                let measures = if quic {
                    route.link.as_ref().and_then(|l| stats(&l.id))
                } else {
                    route
                        .sample
                        .map(|s| (s.rtt_ms.into(), s.lost.into(), s.sent.into()))
                };
                let health = if !p.active(t, &self.limits) {
                    "inactive"
                } else if route.link.as_ref().is_some_and(|l| l.deadline <= t) {
                    "timeout"
                } else if !quic && route.link.is_some() {
                    "probing"
                } else if route.ticket.as_ref().is_some_and(|x| x.until > t) {
                    "handshake"
                } else if route.path == Path::Https && route.failure.is_some() {
                    "fallback"
                } else {
                    "active"
                };
                players.push(json!({
                    "seat":seat, "path":route.path, "transport_generation":route.generation,
                    "health":health, "last_failure":route.failure,
                    "measurement":match route.path {
                        Path::Quic => "server packets", Path::Https => "client requests", Path::Direct => "client probes",
                    },
                    "rtt_ms":measures.map(|m|m.0),
                    "lost":measures.map(|m|m.1), "sent":measures.map(|m|m.2),
                    "traffic":route.traffic,
                    "peer_rx_bytes":route.sample.filter(|_|route.path==Path::Direct).map(|s|s.peer_rx_bytes),
                    "peer_tx_bytes":route.sample.filter(|_|route.path==Path::Direct).map(|s|s.peer_tx_bytes),
                }));
            }
            rooms.push(json!({
                "game":id, "room_ref":r.reference,
                "occupied":r.players.len(), "capacity":r.capacity,
                "generation":r.generation, "reason":r.reason,
                "reconnects":r.reconnects, "players":players
            }));
        }
        rooms.sort_unstable_by_key(|r| r["room_ref"].as_u64());
        let current = self.window.second == t / 1000;
        let games: Vec<_> = self
            .games
            .values()
            .take(max)
            .map(|g| {
                let (rooms, players) = counts.get(g.id.as_str()).copied().unwrap_or_default();
                let meter = self.window.games.get(&g.id).filter(|_| current);
                json!({
                    "game":g.id, "enabled":g.enabled, "policy":g.policy,
                    "rooms":rooms, "players":players, "seat_limit":g.players,
                    "quotas":g.quotas, "requests":meter.map_or(0,|m|m.count),
                    "in_bytes":meter.map_or(0,|m|m.rx), "out_bytes":meter.map_or(0,|m|m.tx)
                })
            })
            .collect();
        let (nr, np) = self.counts();
        json!({
            "overview":{
                "games":self.games.len(), "rooms":nr, "players":np,
                "https":paths[0], "direct":paths[1], "quic":paths[2],
                "ingress_Bps":self.last_rate.0, "egress_Bps":self.last_rate.1
            },
            "games":games, "rooms":rooms,
            "truncated":nr>max||self.games.len()>max||samples<np
        })
    }
}
