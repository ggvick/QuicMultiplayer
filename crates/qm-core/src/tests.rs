use super::*;
use serde_json::json;
const ORIGIN: &str = "https://play.test";
const T: u64 = 1_000_000;
fn setup() -> Core {
    let games = ["a", "b"].map(|id| {
        (
            id.into(),
            Game {
                id: id.into(),
                keys: HashMap::new(),
                enabled: true,
                origins: vec![ORIGIN.into()],
                policy: Policy::DirectFirst,
                players: 4,
                quotas: Quotas::default(),
            },
        )
    });
    Core::new(Limits::default(), games.into())
}
fn claims(c: &Core, command: Command) -> Claims {
    Claims {
        iss: "a".into(),
        aud: "qm".into(),
        iat: T / 1000,
        exp: T / 1000 + 30,
        boot: c.boot.clone(),
        op: random_id(),
        jti: random_id(),
        command,
    }
}
fn room(c: &mut Core) -> String {
    let Receipt::Room { room } = c
        .command(claims(c, Command::CreateRoom { capacity: 2 }), T)
        .unwrap()
    else {
        panic!()
    };
    room
}
fn join(c: &mut Core, id: &str, seat: Seat) -> Claims {
    let Receipt::Invite { invite } = c
        .command(
            claims(
                c,
                Command::Invite {
                    room: id.into(),
                    seat,
                },
            ),
            T,
        )
        .unwrap()
    else {
        panic!()
    };
    claims(
        c,
        Command::JoinRoom {
            room: id.into(),
            seat,
            invite,
            origin: ORIGIN.into(),
        },
    )
}
fn seat(c: &mut Core, id: &str, s: Seat) -> Credentials {
    let cmd = join(c, id, s);
    let Receipt::Grant { grant } = c.command(cmd, T).unwrap() else {
        panic!()
    };
    c.claim(&grant, ORIGIN, T).unwrap()
}
fn pair() -> (Core, Exchange, Exchange) {
    let mut c = setup();
    let id = room(&mut c);
    let mut player = |s| Exchange {
        session: seat(&mut c, &id, s).session,
        generation: 3,
        ..Default::default()
    };
    let a = player(0);
    let b = player(1);
    (c, a, b)
}
fn get(c: &mut Core, x: &Exchange) -> Snapshot {
    let Reply::Data(data) = c.exchange(x.clone(), ORIGIN, T).unwrap() else {
        panic!()
    };
    data
}
#[test]
fn operation_retry_replay_expiry_and_restart() {
    let mut c = setup();
    let mut cmd = claims(&c, Command::CreateRoom { capacity: 2 });
    c.command(cmd.clone(), T).unwrap();
    assert_eq!(c.command(cmd.clone(), T).unwrap_err(), Replay);
    cmd.jti = random_id();
    c.command(cmd.clone(), T).unwrap();
    assert_eq!(c.counts(), (1, 0));
    cmd.jti = random_id();
    cmd.command = Command::CreateRoom { capacity: 3 };
    assert_eq!(c.command(cmd.clone(), T).unwrap_err(), Conflict);
    assert_eq!(c.command(cmd.clone(), T + 30000).unwrap_err(), Expired);
    assert_eq!(setup().command(cmd, T).unwrap_err(), Denied);
}
#[test]
fn tenant_seat_origin_and_disabled_game() {
    let mut c = setup();
    let id = room(&mut c);
    let mut cmd = join(&mut c, &id, 0);
    cmd.iss = "b".into();
    assert_eq!(c.command(cmd.clone(), T).unwrap_err(), Denied);
    cmd.iss = "a".into();
    let Receipt::Grant { grant } = c.command(cmd, T).unwrap() else {
        panic!()
    };
    assert!(c.claim(&grant, "https://other.test", T).is_err());
    c.claim(&grant, ORIGIN, T).unwrap();
    assert!(c.claim(&grant, ORIGIN, T).is_err());
    c.games.get_mut("a").unwrap().enabled = false;
    let cmd = claims(&c, Command::CloseRoom { room: id });
    assert_eq!(c.command(cmd, T).unwrap_err(), Denied)
}
#[test]
fn expired_invite_and_grant() {
    let mut c = setup();
    let id = room(&mut c);
    let mut cmd = join(&mut c, &id, 0);
    cmd.iat += 300;
    cmd.exp += 300;
    assert_eq!(c.command(cmd, T + 300000).unwrap_err(), Denied);
    let cmd = join(&mut c, &id, 1);
    let Receipt::Grant { grant } = c.command(cmd, T).unwrap() else {
        panic!()
    };
    assert!(c.claim(&grant, ORIGIN, T + 30000).is_err())
}
#[test]
fn rotating_resume_revokes_session_and_link() {
    let mut c = setup();
    let id = room(&mut c);
    let p = seat(&mut c, &id, 0);
    let x = Exchange {
        session: p.session.clone(),
        ticket: true,
        generation: 2,
        ..Default::default()
    };
    let ticket = get(&mut c, &x).ticket.unwrap();
    c.attach(&ticket, ORIGIN, T).unwrap();
    assert!(c.attach(&ticket, ORIGIN, T).is_err());
    let next = c.resume(&p.resume, ORIGIN, T + 1).unwrap();
    assert_ne!(next.session, p.session);
    assert!(!c.linked(&ticket, T + 1));
    assert!(c.resume(&p.resume, ORIGIN, T + 1).is_err());
    assert!(c.exchange(x, ORIGIN, T + 1).is_err());
    assert!(c.resume(&next.resume, ORIGIN, T + 31000).is_err())
}
#[test]
fn retries_cursors_latest_input_and_laggard() {
    let (mut c, mut a, mut b) = pair();
    c.limits.queue = 2;
    a.events.push(Event {
        seq: 1,
        data: json!(1),
    });
    for seq in 1..=5 {
        a.input = Some(Input {
            seq,
            data: json!(seq),
        });
        get(&mut c, &a);
    }
    let snap = get(&mut c, &b);
    assert_eq!(snap.inputs.len(), 1);
    assert_eq!(snap.inputs[0].input.seq, 5);
    assert_eq!(snap.events.len(), 1);
    assert_eq!(get(&mut c, &b).events[0].cursor, 1);
    b.ack = 1;
    assert!(get(&mut c, &b).events.is_empty());
    for seq in 2..=4 {
        a.events[0].seq = seq;
        get(&mut c, &a);
    }
    assert!(c.exchange(b, ORIGIN, T).is_err());
    assert_eq!(c.counts(), (1, 1))
}
#[test]
fn all_ready_and_stale_generation() {
    let (mut c, mut a, mut b) = pair();
    a.ready = Some(Path::Quic);
    assert!(c.exchange(a.clone(), ORIGIN, T).is_err());
    a.ready = Some(Path::Direct);
    assert_eq!(get(&mut c, &a).path, Path::Https);
    b.ready = Some(Path::Direct);
    assert_eq!(get(&mut c, &b).path, Path::Direct);
    a.ready = Some(Path::Https);
    assert_eq!(get(&mut c, &a).path, Path::Direct);
    a.generation += 1;
    assert_eq!(get(&mut c, &a).path, Path::Https);
    b.ready = None;
    b.input = Some(Input {
        seq: 1,
        data: json!("stale"),
    });
    get(&mut c, &b);
    assert!(get(&mut c, &a).inputs.is_empty())
}
#[test]
fn source_game_and_fanout_budgets() {
    let mut c = setup();
    c.limits.burst = 0;
    c.limits.source_rps = 1;
    let ip = "127.0.0.1".parse().unwrap();
    c.source(ip, 1, T).unwrap();
    assert_eq!(c.source(ip, 1, T), Err(Limited));
    c.games.get_mut("a").unwrap().quotas.rps = Some(1);
    c.inbound("a", 1, T).unwrap();
    assert_eq!(c.inbound("a", 1, T), Err(Limited));
    c.inbound("b", 1, T).unwrap();
    c.limits.outbound_bps = 10;
    c.outbound("a", 6, T).unwrap();
    assert_eq!(c.outbound("b", 6, T), Err(Limited));
    c.outbound("b", 6, T + 1000).unwrap()
}

#[test]
fn only_live_credentials_can_spend_a_game_budget() {
    let (mut c, a, _) = pair();
    c.limits.burst = 0;
    c.games.get_mut("a").unwrap().quotas.rps = Some(1);
    let fake = format!("{}x", a.session);
    for proof in [
        Bearer::Session(&fake),
        Bearer::Ticket(&a.session),
        Bearer::Resume(&a.session),
        Bearer::Grant(&a.session),
    ] {
        assert_eq!(c.charge_bearer(proof, ORIGIN, 100, T), Err(Denied));
    }
    let session = Bearer::Session(&a.session);
    assert_eq!(
        c.charge_bearer(session, "https://other.test", 100, T),
        Err(Denied)
    );
    assert_eq!(c.charge_bearer(session, ORIGIN, 100, T).unwrap(), "a");
    assert_eq!(c.charge_bearer(session, ORIGIN, 100, T), Err(Limited));
    assert_eq!(
        c.charge_bearer(session, ORIGIN, 100, T + 31000),
        Err(Denied)
    );
}
#[test]
fn single_long_poll_and_release_on_cancellation() {
    let (mut c, mut a, _) = pair();
    a.wait = true;
    let held = c.exchange(a.clone(), ORIGIN, T).unwrap();
    assert!(matches!(c.exchange(a.clone(), ORIGIN, T), Err(Limited)));
    drop(held);
    assert!(matches!(c.exchange(a, ORIGIN, T), Ok(Reply::Wait(..))));
}
#[test]
fn datagram_probe_before_activation_and_no_self_echo() {
    let (mut c, mut a, mut b) = pair();
    a.ticket = true;
    b.ticket = true;
    let one = get(&mut c, &a).ticket.unwrap();
    let two = get(&mut c, &b).ticket.unwrap();
    c.attach(&one, ORIGIN, T).unwrap();
    c.attach(&two, ORIGIN, T).unwrap();
    a.ticket = false;
    b.ticket = false;
    a.ready = Some(Path::Quic);
    b.ready = a.ready;
    assert!(c.exchange(a.clone(), ORIGIN, T).is_err());
    for (source, peer) in [(&one, &two), (&two, &one)] {
        let nonce = random_id();
        let probe = Datagram::Probe {
            generation: 3,
            nonce: nonce.clone(),
        };
        assert_eq!(
            c.relay(source, probe, T).unwrap().targets,
            vec![peer.clone()]
        );
        let echo = Datagram::Echo {
            generation: 3,
            nonce,
        };
        assert!(c.relay(source, echo.clone(), T).is_err());
        assert_eq!(
            c.relay(peer, echo, T).unwrap().targets,
            vec![source.clone()]
        );
    }
    assert_eq!(get(&mut c, &a).path, Path::Https);
    assert_eq!(get(&mut c, &b).path, Path::Quic);
    let packet = |generation| Datagram::Input {
        generation,
        input: Input {
            seq: 1,
            data: json!(0),
        },
    };
    assert!(c.relay(&one, packet(3), T).is_err());
    assert_eq!(
        c.relay(&one, packet(4), T).unwrap().targets,
        vec![two.clone()]
    );
    assert!(c.relay(&one, packet(4), T).is_err());
    c.detach(&two);
    assert_eq!(get(&mut c, &a).path, Path::Https);
}

#[test]
fn summary_excludes_credentials_room_ids_and_payloads() {
    let (mut c, mut a, b) = pair();
    a.events.push(Event {
        seq: 1,
        data: json!("PRIVATE_PAYLOAD"),
    });
    get(&mut c, &a);
    let v = c.summary(T, 1, |_| None);
    assert_eq!(v["overview"]["players"], 2);
    assert_eq!(v["games"].as_array().unwrap().len(), 1);
    assert_eq!(v["truncated"], true);
    let output = v.to_string();
    for private in [
        &a.session,
        &b.session,
        &c.boot,
        &c.rooms.keys().next().unwrap().1,
        "PRIVATE_PAYLOAD",
    ] {
        assert!(!output.contains(private));
    }
}

#[test]
fn attaching_relay_preserves_pending_https_input_and_signal() {
    let (mut c, mut a, mut b) = pair();
    b.ticket = true;
    let ticket = get(&mut c, &b).ticket.unwrap();
    b.ticket = false;
    // The other client may already have fallen back to RTC while we
    // finish WebTransport authentication in the same HTTPS generation.
    a.signal = Some(json!({"type": "offer", "sdp": "test"}));
    get(&mut c, &a);
    a.signal = None;
    a.input = Some(Input {
        seq: 1,
        data: json!(7),
    });
    get(&mut c, &a);
    c.attach(&ticket, ORIGIN, T).unwrap();
    let snapshot = get(&mut c, &b);
    assert_eq!(snapshot.inputs.len(), 1);
    assert_eq!(
        snapshot.signal,
        Some(json!({"type": "offer", "sdp": "test"}))
    );
    let next = get(&mut c, &b);
    assert!(next.inputs.is_empty() && next.signal.is_none());
}
