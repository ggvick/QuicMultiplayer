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
        transport_generation: 1,
        ..Default::default()
    };
    let a = player(0);
    let b = player(1);
    (c, a, b)
}
fn get(c: &mut Core, x: &Exchange) -> Snapshot {
    let Reply::Data(data, _) = c.exchange(x.clone(), ORIGIN, T).unwrap() else {
        panic!()
    };
    *data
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
        transport_generation: 1,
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
fn direct_needs_both_and_rejects_stale_transport_generation() {
    let (mut c, mut a, mut b) = pair();
    a.ready = Some(Path::Quic);
    assert!(c.exchange(a.clone(), ORIGIN, T).is_err());
    a.ready = Some(Path::Direct);
    assert_eq!(get(&mut c, &a).path, Path::Https);
    b.ready = Some(Path::Direct);
    assert_eq!(get(&mut c, &b).path, Path::Direct);
    a.ready = Some(Path::Https);
    assert_eq!(get(&mut c, &a).path, Path::Direct);
    a.transport_generation += 1;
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
fn probe(c: &mut Core, x: &Exchange, link: &str, t: u64) -> String {
    let nonce = random_id();
    let mut sends = c
        .relay(
            link,
            Datagram::Probe {
                generation: x.generation,
                transport_generation: x.transport_generation,
                nonce: nonce.clone(),
            },
            t,
        )
        .unwrap();
    assert_eq!(sends.len(), 1);
    let reply = sends.pop().unwrap();
    assert_eq!(reply.target, link);
    let Downlink::Echo {
        nonce: echo,
        challenge,
        ..
    } = reply.packet
    else {
        panic!()
    };
    assert_eq!(echo, nonce);
    assert_ne!(echo, challenge);
    challenge
}
fn activate(c: &mut Core, x: &mut Exchange) -> String {
    x.ticket = true;
    let link = get(c, x).ticket.unwrap();
    x.ticket = false;
    c.attach(&link, ORIGIN, T).unwrap();
    x.proof = Some(probe(c, x, &link, T));
    x.ready = Some(Path::Quic);
    let snap = get(c, x);
    assert_eq!(snap.path, Path::Quic);
    assert_eq!(snap.generation, x.generation);
    x.transport_generation = snap.transport_generation;
    x.ready = None;
    x.proof = None;
    link
}
fn packet(x: &Exchange, seq: u64) -> Datagram {
    Datagram::Input {
        generation: x.generation,
        transport_generation: x.transport_generation,
        input: Input {
            seq,
            data: json!(seq),
        },
    }
}

#[test]
fn solo_activation_challenge_binding_and_membership_change() {
    let mut c = setup();
    let id = room(&mut c);
    let mut a = Exchange {
        session: seat(&mut c, &id, 0).session,
        generation: 2,
        transport_generation: 1,
        ..Default::default()
    };
    let one = activate(&mut c, &mut a);
    let mut b = Exchange {
        session: seat(&mut c, &id, 1).session,
        generation: 3,
        transport_generation: 1,
        ticket: true,
        ..Default::default()
    };
    assert!(matches!(c.relay(&one, packet(&a, 1), T), Err(Stale)));
    a.generation = 3;
    assert_eq!(get(&mut c, &a).path, Path::Quic);
    let two = get(&mut c, &b).ticket.unwrap();
    assert!(c.attach(&two, "https://other.test", T).is_err());
    c.attach(&two, ORIGIN, T).unwrap();
    b.ticket = false;
    b.ready = Some(Path::Quic);
    b.proof = Some(probe(&mut c, &a, &one, T));
    assert!(matches!(c.exchange(b.clone(), ORIGIN, T), Err(Stale)));
    let old = probe(&mut c, &b, &two, T);
    let fresh = probe(&mut c, &b, &two, T);
    b.proof = Some(old);
    assert!(matches!(c.exchange(b.clone(), ORIGIN, T), Err(Stale)));
    b.proof = Some(fresh);
    assert!(matches!(
        c.exchange(b.clone(), ORIGIN, T + 2001),
        Err(Stale)
    ));
}

#[test]
fn mixed_fanout_watermarks_and_stale_control() {
    let (mut c, mut a, mut b) = pair();
    let one = activate(&mut c, &mut a);
    assert_eq!(get(&mut c, &b).path, Path::Https);
    assert!(c.relay(&one, packet(&a, 3), T).unwrap().is_empty());
    assert!(matches!(c.relay(&one, packet(&a, 2), T), Err(Stale)));
    assert_eq!(get(&mut c, &b).inputs[0].input.seq, 3);
    b.input = Some(Input {
        seq: 1,
        data: json!("up"),
    });
    let Reply::Data(_, sends) = c.exchange(b.clone(), ORIGIN, T).unwrap() else {
        panic!()
    };
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].target, one);
    assert!(matches!(
        sends[0].packet,
        Downlink::Input {
            from: 1,
            transport_generation: 2,
            ..
        }
    ));
    b.input = None;
    let two = activate(&mut c, &mut b);
    assert!(matches!(c.relay(&two, packet(&b, 1), T), Err(Stale)));
    assert_eq!(c.relay(&one, packet(&a, 4), T).unwrap()[0].target, two);
    let mut obsolete = b.clone();
    obsolete.ready = Some(Path::Https);
    c.detach(&two);
    assert!(c.relay(&two, packet(&b, 2), T).is_err());
    assert_eq!(get(&mut c, &a).path, Path::Quic);
    b.transport_generation += 1;
    let new = activate(&mut c, &mut b);
    c.detach(&two);
    assert_eq!(get(&mut c, &obsolete).path, Path::Quic);
    assert!(matches!(c.relay(&new, packet(&obsolete, 2), T), Err(Stale)));
    assert_eq!(c.relay(&new, packet(&b, 2), T).unwrap()[0].target, one);
}

#[test]
fn heartbeat_expiry_is_per_link_and_challenges_are_single_use() {
    let (mut c, mut a, mut b) = pair();
    let one = activate(&mut c, &mut a);
    let two = activate(&mut c, &mut b);
    let challenge = probe(&mut c, &a, &one, T + 3000);
    let ack = Datagram::Echo {
        generation: 3,
        transport_generation: 2,
        challenge,
    };
    assert!(c.relay(&two, ack.clone(), T + 3000).is_err());
    assert!(c.relay(&one, ack.clone(), T + 3000).unwrap().is_empty());
    assert!(matches!(c.relay(&one, ack, T + 3000), Err(Stale)));
    c.cleanup(T + 4001);
    assert!(c.linked(&one, T + 4001));
    assert!(!c.linked(&two, T + 4001));
    let snapshot = c.summary(T + 4001, 5, |_| Some((9, 1, 10)));
    let players = &snapshot["rooms"][0]["players"];
    assert_eq!(players[0]["path"], "quic");
    assert_eq!(players[0]["rtt_ms"], 9);
    assert_eq!(players[1]["path"], "https");
    assert_eq!(players[1]["last_failure"], "heartbeat_timeout");
}

#[test]
fn private_and_https_restrict_candidates() {
    for policy in [Policy::Private, Policy::Https] {
        let (mut c, mut a, _) = pair();
        c.games.get_mut("a").unwrap().policy = policy;
        a.ready = Some(Path::Direct);
        assert!(matches!(c.exchange(a.clone(), ORIGIN, T), Err(Denied)));
        a.ready = None;
        a.signal = Some(json!({"type":"offer","sdp":"x"}));
        assert!(matches!(c.exchange(a.clone(), ORIGIN, T), Err(Denied)));
        a.signal = None;
        a.ticket = true;
        assert_eq!(c.exchange(a, ORIGIN, T).is_ok(), policy == Policy::Private);
    }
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

#[test]
fn queued_latest_inputs_and_reliable_events_survive_a_local_upgrade() {
    let (mut c, mut a, mut b) = pair();
    let first = activate(&mut c, &mut a);
    b.ticket = true;
    let second = get(&mut c, &b).ticket.unwrap();
    c.attach(&second, ORIGIN, T).unwrap();
    b.ticket = false;
    for seq in 1..=250 {
        assert!(c.relay(&first, packet(&a, seq), T).unwrap().is_empty());
    }
    a.events = vec![
        Event {
            seq: 1,
            data: json!("first"),
        },
        Event {
            seq: 2,
            data: json!("second"),
        },
    ];
    get(&mut c, &a);
    b.ready = Some(Path::Quic);
    b.proof = Some(probe(&mut c, &b, &second, T));
    let transition = get(&mut c, &b);
    assert_eq!(transition.inputs.len(), 1);
    assert_eq!(transition.inputs[0].input.seq, 250);
    assert_eq!(transition.events.len(), 2);
    // A delayed HTTPS request can still acknowledge reliable data; its
    // obsolete input and fallback must never affect the new link.
    b.proof = None;
    b.ready = None;
    b.ack = 1;
    b.input = Some(Input {
        seq: 500,
        data: json!("obsolete"),
    });
    let Reply::Data(snapshot, sends) = c.exchange(b.clone(), ORIGIN, T).unwrap() else {
        panic!()
    };
    assert!(sends.is_empty());
    assert_eq!(snapshot.path, Path::Quic);
    assert_eq!(snapshot.events.len(), 1);
    assert_eq!(snapshot.events[0].cursor, 2);
    b.transport_generation = 2;
    assert_eq!(c.relay(&second, packet(&b, 1), T).unwrap()[0].target, first);
    assert_eq!(
        c.relay(&first, packet(&a, 251), T).unwrap()[0].target,
        second
    );
}

#[test]
fn superseded_ticket_link_and_proof_cannot_take_over() {
    let (mut c, mut a, _) = pair();
    a.ticket = true;
    let unused = get(&mut c, &a).ticket.unwrap();
    let first = get(&mut c, &a).ticket.unwrap();
    assert!(matches!(c.attach(&unused, ORIGIN, T), Err(Denied)));
    c.attach(&first, ORIGIN, T).unwrap();
    let proof = probe(&mut c, &a, &first, T);
    let replacement = get(&mut c, &a).ticket.unwrap();
    c.attach(&replacement, ORIGIN, T).unwrap();
    c.detach(&first);
    assert!(c.linked(&replacement, T));
    assert!(!c.linked(&first, T));
    a.ticket = false;
    a.ready = Some(Path::Quic);
    a.proof = Some(proof);
    assert!(matches!(c.exchange(a.clone(), ORIGIN, T), Err(Stale)));
    assert!(!c.check_link(&replacement, T + c.limits.transition_ms));
    assert!(matches!(
        c.relay(&replacement, packet(&a, 10), T),
        Err(Denied)
    ));
}
