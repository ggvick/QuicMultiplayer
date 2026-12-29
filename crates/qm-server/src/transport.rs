use super::*;
use anyhow::{Result, ensure};
use wtransport::{Connection, Endpoint, ServerConfig, endpoint::IncomingSession};
pub fn endpoint(
    c: &Config,
    tls: &rustls::ServerConfig,
) -> Result<Endpoint<wtransport::endpoint::endpoint_side::Server>> {
    let mut tls = tls.clone();
    tls.alpn_protocols = vec![wtransport::tls::WEBTRANSPORT_ALPN.to_vec()];
    let mut transport = wtransport::quinn::TransportConfig::default();
    transport
        .max_concurrent_bidi_streams(4u32.into())
        .max_concurrent_uni_streams(8u32.into())
        .stream_receive_window(16384u32.into())
        .receive_window(65536u32.into())
        .datagram_receive_buffer_size(Some(16384))
        .datagram_send_buffer_size(16384)
        .max_idle_timeout(Some(ms(c.limits.reconnect_s * 1000).try_into()?));
    Ok(Endpoint::server(
        ServerConfig::builder()
            .with_bind_address(c.quic)
            .with_custom_tls_and_transport(tls, transport)
            .build(),
    )?)
}
// Also release the link if the handshake times out or the acknowledgement fails.
struct Attachment<'a> {
    app: &'a App,
    link: String,
}
impl Drop for Attachment<'_> {
    fn drop(&mut self) {
        let mut state = self.app.state();
        state.links.remove(&self.link);
        state.core.detach(&self.link);
    }
}
async fn authenticate(
    app: &App,
    incoming: IncomingSession,
) -> Result<(Connection, Attachment<'_>)> {
    let req = incoming.await?;
    let origin = req.origin().unwrap_or_default().to_string();
    ensure!(
        req.path() == "/v2/transport" && app.c.origins.contains(&origin),
        "origin or path"
    );
    let ip = req.remote_address().ip();
    let conn = req.accept().await?;
    let (mut tx, mut rx) = conn.accept_bi().await?;
    let mut len = [0; 2];
    rx.read_exact(&mut len).await?;
    let len = u16::from_be_bytes(len) as usize;
    ensure!((1..=256).contains(&len), "grant length");
    let mut buf = vec![0; len];
    rx.read_exact(&mut buf).await?;
    let link = String::from_utf8(buf)?;
    {
        let t = now();
        let mut st = app.state();
        ensure!(
            st.core
                .source(ip, len, t)
                .and_then(|_| st.core.charge_bearer(
                    qm_core::Bearer::Ticket(&link),
                    &origin,
                    len,
                    t
                ))
                .and_then(|_| st.core.attach(&link, &origin, t))
                .is_ok(),
            "grant"
        );
    }
    let attachment = Attachment { app, link };
    // Drain data queued before authentication. Only process frames after OK.
    while tokio::time::timeout(ms(1), conn.receive_datagram())
        .await
        .is_ok_and(|r| r.is_ok())
    {}
    {
        let mut st = app.state();
        ensure!(
            st.core.linked(&attachment.link, now())
                && st.core.outbound(tenant(&attachment.link), 1, now()).is_ok(),
            "grant"
        );
    }
    tx.write_all(b"1").await?;
    tx.finish().await?;
    Ok((conn, attachment))
}
pub async fn serve(app: Shared, incoming: IncomingSession) {
    let Ok(handshake) = app.handshakes.try_acquire() else {
        incoming.refuse();
        return;
    };
    let Ok(Ok((conn, attachment))) =
        timeout(ms(app.c.limits.handshake_ms), authenticate(&app, incoming)).await
    else {
        return;
    };
    drop(handshake);
    let link = &attachment.link;
    app.state().links.insert(link.clone(), conn.clone());
    let mut check = tokio::time::interval(ms(app.c.limits.heartbeat_ms));
    loop {
        tokio::select! {
            _ = app.stop.cancelled() => break,
            _ = check.tick() => {
                if !app.state().core.check_link(link, now()) { break }
            }
            result = conn.receive_datagram() => {
                let Ok(buf) = result else { break };
                if !forward(&app, link, &conn, &buf){app.state().live.drops+=1;}
            }
        }
    }
    conn.close(0u32.into(), b"");
}

// Only nonblocking QUIC queue operations happen under the admission lock.
fn forward(app: &App, link: &str, conn: &Connection, buf: &[u8]) -> bool {
    let mut st = app.state();
    let t = now();
    let id = tenant(link);
    if !st.core.linked(link, t)
        || st
            .core
            .source(conn.remote_address().ip(), buf.len(), t)
            .and_then(|_| st.core.inbound(id, buf.len(), t))
            .is_err()
    {
        return false;
    }
    st.core.traffic(link, buf.len(), false);
    if buf.len() > app.c.limits.frame_bytes as usize {
        return false;
    }
    let Ok(d) = serde_json::from_slice(buf) else {
        return false;
    };
    let Ok(relay) = st.core.relay(link, d, t) else {
        return false;
    };
    send(&mut st, id, &relay, t);
    true
}

// Both HTTPS and QUIC ingress call this before releasing the admission lock.
// The recipient's link and transport generation cannot rotate underneath us.
pub fn send(st: &mut Hub, id: &str, sends: &[qm_core::Relay], t: u64) {
    for relay in sends {
        let Ok(data) = serde_json::to_vec(&relay.packet) else {
            st.live.drops += 1;
            continue;
        };
        if st.core.outbound(id, data.len(), t).is_ok()
            && st
                .links
                .get(&relay.target)
                .is_some_and(|peer| peer.send_datagram(&data).is_ok())
        {
            st.core.traffic(&relay.target, data.len(), true);
        } else {
            st.live.drops += 1;
        }
    }
}
