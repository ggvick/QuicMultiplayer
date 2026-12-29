//! The viewer only knows the loopback port. No config reads, secrets or writes.
use super::*;
use axum::{Json, http::StatusCode};
use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute, queue,
    style::{Color, Print, ResetColor, SetForegroundColor},
    terminal as term,
};
use serde_json::{Value, json};
use std::io::{IsTerminal, Read, Write};
const MAX: usize = 4 * 1024 * 1024;

pub fn routes(app: Shared) -> Router {
    let ready = app.clone();
    let cert = app.clone();
    Router::new()
        .route("/health", get(|| async { StatusCode::OK }))
        .route(
            "/ready",
            get(move || async move {
                if !ready.stop.is_cancelled() && (ready.c.proxy || ready.state().live.usable()) {
                    StatusCode::OK
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                }
            }),
        )
        .route(
            "/certificate",
            get(move || async move {
                if cert.state().live.usable() {
                    StatusCode::OK
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                }
            }),
        )
        .route("/status", get(move || async move { Json(snapshot(&app)) }))
}
fn snapshot(app: &App) -> Value {
    let c = &app.c;
    let h = app.state();
    let live = &h.live;
    let mut v = h
        .core
        .summary(now(), c.limits.status_rows as usize, |link| {
            h.links.get(link).map(|conn| {
                let p = conn.quic_connection().stats().path;
                (p.rtt.as_millis() as u64, p.lost_packets, p.sent_packets)
            })
        });
    let expiry = live.identity.as_ref().map(|i| i.expiry);
    let phase = live.phase(c.limits.tls_warn_before_s);
    v["overview"]["live"] = json!(!app.stop.is_cancelled());
    v["overview"]["uptime_s"] = json!(live.started.elapsed().as_secs());
    v["overview"]["api_ready"] = json!(c.proxy || live.usable());
    v["overview"]["certificate"] = json!(phase);
    v["overview"]["quic_ready"] = json!(live.usable());
    v["overview"]["drops"] = json!(live.drops);
    v["overview"]["errors"] = json!(live.errors);
    v["overview"]["session_limit"] = json!(c.limits.max_sessions);
    v["overview"]["room_limit"] = json!(c.limits.max_rooms);
    v["overview"]["egress_limit_Bps"] = json!(c.limits.outbound_bps);
    v["overview"]["ingress_limit_Bps"] = json!(c.limits.inbound_bps);
    v["configuration"] = json!({"http_listener":c.http,"quic_listener":c.quic,
    "public_api":c.info.https,"public_webtransport":c.info.transport,"proxy":c.proxy,
    "origin_count":c.origins.len(),"stun_count":c.info.stun.len(),"trusted_networks":c.trusted.len(),
    "metrics":c.metrics,"level":c.level.as_str(),"json_logs":c.json,"compact":c.compact,
    "recreate":"All environment changes. TLS and registry file contents reload live."});
    v["limits"] = json!(c.limits);
    v["certificate"] = json!({"source":c.source.mode,"resolver":c.source.resolver,"hosts":c.source.hosts,
    "state":phase,"expires_unix":expiry,"remaining_s":expiry.map(|e|(e-(now()/1000) as i64).max(0)),
    "next_scan_unix":live.next,"last_applied_unix":live.last_good,"revision":live.revision,"error":live.error});
    v
}

fn fetch() -> Result<Value> {
    let mut stream =
        std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], health_port()?).into(), ms(1000))?;
    stream.set_read_timeout(Some(ms(2000)))?;
    stream.write_all(b"GET /status HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    let mut data = Vec::new();
    stream.take(MAX as u64 + 1).read_to_end(&mut data)?;
    ensure!(data.len() <= MAX, "status exceeds viewer bound");
    let start = data
        .windows(4)
        .position(|s| s == b"\r\n\r\n")
        .ok_or_else(|| anyhow::anyhow!("invalid local response"))?;
    serde_json::from_slice(&data[start + 4..]).map_err(|_| anyhow::anyhow!("invalid local status"))
}
fn clean(s: &str) -> String {
    s.chars().filter(|c| matches!(*c, ' '..='~')).collect()
}
fn display(v: &Value) -> String {
    match v {
        Value::Null => "-".into(),
        Value::String(s) => clean(s),
        _ => clean(&v.to_string()),
    }
}
const TABS: [&str; 5] = ["overview", "games", "rooms", "certificate", "configuration"];
#[derive(Default)]
struct View {
    tab: usize,
    filter: String,
    typing: bool,
    compact: bool,
    offset: usize,
}
fn draw(out: &mut impl Write, v: &Value, ui: &mut View) -> Result<()> {
    let (width, height) = term::size()?;
    let w = usize::from(width.saturating_sub(1).max(1));
    let rows = usize::from(height.saturating_sub(4));
    let tab = TABS[ui.tab];
    let compact = ui.compact || w < 72;
    let mut lines = Vec::new();
    let mut line = |s: String| {
        if !s
            .to_ascii_lowercase()
            .contains(&ui.filter.to_ascii_lowercase())
        {
            return;
        }
        for chunk in s.as_bytes().chunks(w) {
            lines.push(String::from_utf8_lossy(chunk).into_owned());
        }
    };
    if let Some(items) = v[tab].as_array() {
        for r in items {
            if tab == "games" {
                line(format!(
                    "{}   {}   {} rooms   {} players   RX {}  TX {} B",
                    display(&r["game"]),
                    if r["enabled"] == true {
                        display(&r["policy"])
                    } else {
                        "disabled".into()
                    },
                    r["rooms"],
                    r["players"],
                    r["in_bytes"],
                    r["out_bytes"]
                ));
                if !compact {
                    line(format!(
                        "  {}   overrides {}",
                        display(&r["game"]),
                        display(&r["quotas"])
                    ))
                }
            } else {
                let title = format!("{} #{}", display(&r["game"]), display(&r["room_ref"]));
                line(format!(
                    "{title}   {}/{} seats   membership {}   {}   resumes {}",
                    r["occupied"],
                    r["capacity"],
                    display(&r["generation"]),
                    display(&r["reason"]),
                    r["reconnects"]
                ));
                for player in r["players"].as_array().into_iter().flatten() {
                    let m = &player["traffic"];
                    let seat = format!("{title} seat {}", player["seat"]);
                    line(format!(
                        "  {seat}   {} g{}   {}   RTT {} ms   lost {}/{} {}",
                        display(&player["path"]),
                        player["transport_generation"],
                        display(&player["health"]),
                        display(&player["rtt_ms"]),
                        display(&player["lost"]),
                        display(&player["sent"]),
                        display(&player["measurement"])
                    ));
                    line(format!(
                        "  {seat}   QM RX {} B / {} msgs   TX {} B / {} msgs   last failure {}",
                        m["rx_bytes"],
                        m["rx_messages"],
                        m["tx_bytes"],
                        m["tx_messages"],
                        display(&player["last_failure"])
                    ));
                    if player["path"] == "direct" {
                        line(format!(
                            "  {seat}   RTC client RX {} B   TX {} B",
                            display(&player["peer_rx_bytes"]),
                            display(&player["peer_tx_bytes"])
                        ));
                    }
                }
            }
        }
        if v["truncated"] == true {
            line("Results capped by QM_STATUS_ROWS or 1024 player samples".into())
        }
    } else {
        for section in [tab, "limits"]
            .into_iter()
            .take(if tab == "configuration" { 2 } else { 1 })
        {
            if let Some(fields) = v[section].as_object() {
                for (name, value) in fields {
                    let label = clean(name).replace('_', " ");
                    line(if compact {
                        format!("{label}  {}", display(value))
                    } else {
                        format!("{label:<24} {}", display(value))
                    })
                }
            }
        }
    }
    let max = lines.len().saturating_sub(rows);
    ui.offset = ui.offset.min(max);
    queue!(
        out,
        cursor::MoveTo(0, 0),
        term::Clear(term::ClearType::All),
        SetForegroundColor(Color::Cyan)
    )?;
    let heading = format!(
        "QM  /  {}   {}   {}s   {}/{}",
        tab.to_uppercase(),
        display(&v["certificate"]["state"]),
        v["overview"]["uptime_s"],
        ui.tab + 1,
        TABS.len()
    );
    queue!(
        out,
        Print(heading.chars().take(w).collect::<String>()),
        ResetColor
    )?;
    let hint = if compact {
        "Tab pages  / search  r refresh  q exit"
    } else {
        "Tab pages    Up/Down scroll    / filter    r refresh    c compact    q exit"
    };
    queue!(out, cursor::MoveTo(0, 1), Print(&hint[..hint.len().min(w)]))?;
    for (i, s) in lines.iter().skip(ui.offset).take(rows).enumerate() {
        queue!(out, cursor::MoveTo(0, i as u16 + 3), Print(s))?;
    }
    let footer = format!(
        "{} /{}   {}-{} of {}",
        if ui.typing { "Filter" } else { "Showing" },
        ui.filter,
        (ui.offset + 1).min(lines.len()),
        (ui.offset + rows).min(lines.len()),
        lines.len()
    );
    queue!(
        out,
        cursor::MoveTo(0, height.saturating_sub(1)),
        Print(&footer[..footer.len().min(w)])
    )?;
    out.flush()?;
    Ok(())
}
struct Screen;
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(
            std::io::stdout(),
            ResetColor,
            cursor::Show,
            term::LeaveAlternateScreen
        );
        let _ = term::disable_raw_mode();
    }
}
pub fn view(interactive: bool) -> Result<()> {
    let mut value = fetch()?;
    if !interactive {
        println!("{value}");
        return Ok(());
    }
    let mut out = std::io::stdout();
    ensure!(
        out.is_terminal() && std::io::stdin().is_terminal(),
        "qm tui requires an interactive terminal"
    );
    term::enable_raw_mode()?;
    let _screen = Screen;
    execute!(out, term::EnterAlternateScreen, cursor::Hide)?;
    let mut ui = View {
        compact: value["configuration"]["compact"] == true,
        ..Default::default()
    };
    let interval = ms(value["limits"]["tui_refresh_ms"]
        .as_u64()
        .unwrap_or(1500)
        .clamp(250, 60000));
    let mut next = std::time::Instant::now() + interval;
    loop {
        draw(&mut out, &value, &mut ui)?;
        if event::poll(next.saturating_duration_since(std::time::Instant::now()))?
            && let Event::Key(k) = event::read()?
            && k.kind != KeyEventKind::Release
        {
            use KeyCode::*;
            match k.code {
                Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break,
                Esc | Enter if ui.typing => ui.typing = false,
                Backspace if ui.typing => {
                    ui.filter.pop();
                }
                Char(c) if ui.typing => {
                    if (' '..='~').contains(&c) && ui.filter.len() < 64 {
                        ui.filter.push(c)
                    }
                }
                Char('q') | Esc => break,
                Char('/') => {
                    ui.typing = true;
                    ui.filter.clear();
                    ui.offset = 0
                }
                Char('c') => ui.compact = !ui.compact,
                Char('r') => next = std::time::Instant::now(),
                Up => ui.offset = ui.offset.saturating_sub(1),
                Down => ui.offset += 1,
                Left | BackTab => {
                    ui.tab = (ui.tab + TABS.len() - 1) % TABS.len();
                    ui.offset = 0
                }
                Right | Tab => {
                    ui.tab = (ui.tab + 1) % TABS.len();
                    ui.offset = 0
                }
                _ => {}
            }
        }
        if std::time::Instant::now() >= next {
            value = fetch()?;
            next = std::time::Instant::now() + interval
        }
    }
    Ok(())
}

#[test]
fn terminal_control_sequences_are_not_executable() {
    assert_eq!(clean("example\x1b[2J\r\n\u{009b}"), "example[2J");
}
