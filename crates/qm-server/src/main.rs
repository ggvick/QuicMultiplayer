mod api;
mod cert;
mod config;
mod dashboard;
mod reload;
mod traefik;
mod transport;
use anyhow::{Result, ensure};
use axum::{Extension, Router, routing::get};
use config::Config;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use qm_core::{Core, Reply};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::timeout,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use tracing::info;
type Shared = Arc<App>;
type Keys = HashMap<(String, String), jsonwebtoken::DecodingKey>;
struct Hub {
    live: reload::Live,
    keys: Keys,
    core: Core,
    links: HashMap<String, wtransport::Connection>,
}
struct App {
    c: Config,
    hub: Arc<Mutex<Hub>>,
    tls: Arc<rustls::ServerConfig>,
    handshakes: Semaphore,
    requests: Semaphore,
    stop: CancellationToken,
}
impl App {
    fn state(&self) -> MutexGuard<'_, Hub> {
        self.hub.lock().unwrap()
    }
}
fn tenant(token: &str) -> &str {
    token.split('.').next().unwrap_or_default()
}
fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}
async fn http(app: Shared, socket: TcpStream, router: Router) {
    let Ok(permit) = app.handshakes.try_acquire() else {
        return;
    };
    let Ok(peer) = socket.peer_addr() else { return };
    let duration = ms(app.c.limits.handshake_ms);
    trait Stream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin {}
    impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin> Stream for T {}
    let stream: Box<dyn Stream> = if app.c.proxy {
        if !app.c.trusted.iter().any(|n| n.contains(&peer.ip())) {
            return;
        }
        Box::new(socket)
    } else {
        let acceptor = tokio_rustls::TlsAcceptor::from(app.tls.clone());
        let Ok(Ok(tls)) = timeout(duration, acceptor.accept(socket)).await else {
            return;
        };
        Box::new(tls)
    };
    drop(permit);
    let service = TowerToHyperService::new(router.layer(Extension(peer.ip())));
    let mut builder = hyper::server::conn::http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(duration)
        .max_buf_size(16384);
    let conn = builder.serve_connection(TokioIo::new(stream), service);
    tokio::pin!(conn);
    tokio::select! {
        _ = &mut conn => {},
        _ = app.stop.cancelled() => {
            conn.as_mut().graceful_shutdown();
            let _ = conn.await;
        }
    }
}
async fn signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).unwrap();
    tokio::select! {_=term.recv()=>{},_=tokio::signal::ctrl_c()=>{}}
}
async fn run(mut c: Config) -> Result<()> {
    use tracing_subscriber::{filter::Targets, prelude::*};
    let logs = tracing_subscriber::fmt::layer()
        .with_target(false)
        .with_ansi(false);
    let subscriber = tracing_subscriber::registry().with(Targets::new().with_target("qm", c.level));
    if c.json {
        subscriber.with(logs.json()).init()
    } else {
        subscriber.with(logs).init()
    }
    let core = Core::new(c.limits.clone(), std::mem::take(&mut c.games));
    c.info.boot = core.boot.clone();
    let tcp = TcpListener::bind(c.http).await?;
    let hub = Arc::new(Mutex::new(Hub {
        core,
        keys: std::mem::take(&mut c.keys),
        live: reload::Live::new(&mut c),
        links: HashMap::new(),
    }));
    let tls = reload::tls(&hub)?;
    let udp = transport::endpoint(&c, &tls)?;
    let health = TcpListener::bind(("127.0.0.1", c.limits.health_port as u16)).await?;
    let cap = Arc::new(Semaphore::new(c.limits.max_connections as usize));
    let app = Arc::new(App {
        hub,
        tls: Arc::new(tls),
        handshakes: Semaphore::new(c.limits.max_handshakes as usize),
        requests: Semaphore::new(c.limits.max_requests as usize),
        stop: CancellationToken::new(),
        c,
    });

    let mut private = dashboard::routes(app.clone());
    if app.c.metrics {
        let a = app.clone();
        private = private.route(
            "/metrics",
            get(move || async move {
                let (r, p) = a.state().core.counts();
                format!("qm_rooms {r}\nqm_players {p}\n")
            }),
        );
    }
    let tasks = TaskTracker::new();
    tasks.spawn(
        axum::serve(health, private)
            .with_graceful_shutdown(app.stop.clone().cancelled_owned())
            .into_future(),
    );
    tasks.spawn(reload::watch(app.clone()));
    let api = Router::new().fallback(api::api).with_state(app.clone());
    let mut interval = tokio::time::interval(ms(app.c.limits.cleanup_ms));
    let shutdown = signal();
    tokio::pin!(shutdown);
    info!(http=%app.c.http,quic=%app.c.quic,source=app.c.source.mode,certificate=app.state().live.usable(),"listeners bound");
    let mut accept_after = tokio::time::Instant::now();
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            _ = interval.tick() => app.state().core.cleanup(now()),
            result = async {
                if accept_after > tokio::time::Instant::now() {
                    tokio::time::sleep_until(accept_after).await;
                }
                tcp.accept().await
            } => {
                let (socket, _) = match result {
                    Ok(peer) => peer,
                    Err(e) => {
                        // A transient accept error must not terminate every room.
                        tracing::warn!(kind=?e.kind(), "TCP accept failed, retrying");
                        accept_after = tokio::time::Instant::now() + ms(250);
                        continue;
                    }
                };
                if let Ok(permit) = cap.clone().try_acquire_owned() {
                    let app = app.clone();
                    let router = api.clone();
                    tasks.spawn(async move {
                        let _permit = permit;
                        http(app, socket, router).await;
                    });
                }
            }
            incoming = udp.accept() => {
                if let Ok(permit) = cap.clone().try_acquire_owned() {
                    let app = app.clone();
                    tasks.spawn(async move {
                        let _permit = permit;
                        transport::serve(app, incoming).await;
                    });
                } else {
                    incoming.refuse();
                }
            }
        }
    }
    app.stop.cancel();
    tasks.close();
    udp.close(0u32.into(), b"");
    let drained = timeout(Duration::from_secs(app.c.limits.shutdown_s), tasks.wait())
        .await
        .is_ok();
    info!(drained, "shutdown");
    Ok(())
}
fn health_port() -> Result<u16> {
    let port = std::env::var("QM_HEALTH_PORT")
        .ok()
        .filter(|s| !s.is_empty())
        .map_or(Ok(qm_core::Limits::default().health_port as u16), |s| {
            s.parse()
        })?;
    Ok(port)
}
async fn healthcheck() -> Result<()> {
    let mut stream = TcpStream::connect(("127.0.0.1", health_port()?)).await?;
    stream
        .write_all(b"GET /ready HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;
    let mut buf = [0; 12];
    stream.read_exact(&mut buf).await?;
    ensure!(&buf == b"HTTP/1.1 200", "not ready");
    Ok(())
}
#[tokio::main]
async fn main() -> Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("healthcheck") => timeout(ms(2000), healthcheck()).await??,
        Some("check-config") => {
            let c = Config::load()?;
            println!("TLS source {}", c.source.mode);
            ensure!(
                c.identity.is_some(),
                "waiting for first issuance, verify the HTTPS router, dedicated resolver and challenge"
            );
            println!("configuration valid");
        }
        Some("status") if std::env::args().nth(2).as_deref() == Some("--json") => {
            dashboard::view(false)?
        }
        Some("tui") => dashboard::view(true)?,
        Some("reference") => println!("{}", serde_json::to_string(&config::reference())?),
        Some("schemas") => println!("{}", qm_protocol::schemas()),
        None | Some("serve") => run(Config::load()?).await?,
        _ => anyhow::bail!(
            "expected serve, check-config, healthcheck, tui, status --json, reference or schemas"
        ),
    }
    Ok(())
}
