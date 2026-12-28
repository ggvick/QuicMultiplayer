//! One commit point for TLS and admission policy. No I/O while holding the hub.
use super::*;
use notify::{EventKind, RecursiveMode, Watcher};
use rustls::{
    server::{ClientHello, NoServerSessionStorage, ResolvesServerCert},
    sign::CertifiedKey,
};
use std::sync::Weak;

pub struct Live {
    pub identity: Option<cert::Identity>,
    pub started: std::time::Instant,
    pub revision: u64,
    pub last_good: Option<u64>,
    pub next: u64,
    pub error: Option<String>,
    pub errors: u64,
    pub drops: u64,
}
impl Live {
    pub fn new(c: &mut Config) -> Self {
        Self {
            last_good: c.identity.as_ref().map(|_| now() / 1000),
            identity: c.identity.take(),
            started: std::time::Instant::now(),
            revision: 1,
            next: now() / 1000 + c.limits.tls_reload_interval_s,
            error: None,
            errors: 0,
            drops: 0,
        }
    }
    pub fn usable(&self) -> bool {
        self.identity.as_ref().is_some_and(cert::Identity::valid)
    }
    pub fn phase(&self, warn: u64) -> &'static str {
        if self.error.is_some() {
            return "degraded";
        }
        match &self.identity {
            None => "waiting",
            Some(c) if !c.valid() => "degraded",
            Some(c) if c.expiry <= ((now() / 1000) + warn) as i64 => "expiring",
            Some(_) => "healthy",
        }
    }
}

struct Resolver(Weak<Mutex<Hub>>);
impl std::fmt::Debug for Resolver {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("QM certificate resolver")
    }
}
impl ResolvesServerCert for Resolver {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let hub = self.0.upgrade()?;
        let state = hub.lock().ok()?;
        state
            .live
            .identity
            .as_ref()
            .filter(|c| c.valid())
            .map(|c| c.key.clone())
    }
}
pub fn tls(hub: &Arc<Mutex<Hub>>) -> Result<rustls::ServerConfig> {
    let mut tls = rustls::ServerConfig::builder_with_provider(cert::provider().into())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Resolver(Arc::downgrade(hub))));
    // Every handshake must observe the current certificate and its expiry.
    tls.session_storage = Arc::new(NoServerSessionStorage {});
    tls.send_tls13_tickets = 0;
    Ok(tls)
}
fn commit(app: &App, config: Config) -> Result<()> {
    let mut h = app.state();
    if config.identity.is_none() && h.live.identity.is_some() {
        anyhow::bail!("empty store after issuance, restore the dedicated resolver")
    }
    let changed = match (&config.identity, &h.live.identity) {
        (Some(new), Some(old)) => new.key.cert != old.key.cert,
        (None, None) => false,
        _ => true,
    };
    let registry = config.games != h.core.games;
    if registry {
        h.core.replace_games(config.games);
        h.keys = config.keys;
        let Hub { links, core, .. } = &mut *h;
        for (link, c) in links.iter() {
            if !core.linked(link, now()) {
                c.close(0u32.into(), b"")
            }
        }
    }
    if changed {
        h.live.identity = config.identity;
    }
    if registry || changed || h.live.error.is_some() {
        h.live.revision += 1;
        h.live.last_good = h.live.identity.as_ref().map(|_| now() / 1000);
        info!(
            registry,
            certificate = changed,
            "live configuration applied"
        );
    }
    h.live.error = None;
    Ok(())
}
async fn rescan(app: &App) {
    for retry in 0..4 {
        let attempt = tokio::task::spawn_blocking(Config::load)
            .await
            .map_err(|_| anyhow::anyhow!("configuration reader unavailable"))
            .and_then(|r| r)
            .and_then(|config| commit(app, config));
        match attempt {
            Ok(()) => return,
            Err(e) if retry == 3 => {
                let msg = format!("{e:#}");
                let mut h = app.state();
                if h.live.error.as_ref() != Some(&msg) {
                    tracing::warn!(reason=%msg,"reload rejected, retaining last good configuration");
                    h.live.error = Some(msg);
                    h.live.errors += 1;
                }
            }
            Err(_) => tokio::time::sleep(ms(50 << retry)).await,
        }
    }
}
pub async fn watch(app: Shared) {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let files = app.c.files.clone();
    let keep = tx.clone();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if event.is_err()
            || event.is_ok_and(|e| {
                !matches!(e.kind, EventKind::Access(_))
                    && (e.need_rescan() || e.paths.iter().any(|p| files.contains(p)))
            })
        {
            let _ = tx.try_send(());
        }
    })
    .ok();
    let parents: std::collections::HashSet<_> =
        app.c.files.iter().filter_map(|p| p.parent()).collect();
    for parent in parents {
        if !watcher
            .as_mut()
            .is_some_and(|w| w.watch(parent, RecursiveMode::NonRecursive).is_ok())
        {
            tracing::warn!("directory notifications unavailable, periodic scans remain active");
        }
    }
    // Close the initial read/watch race.
    let _ = keep.try_send(());
    let mut warning = None;
    let mut clock = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _=app.stop.cancelled()=>break,
            _=clock.tick()=>{
                let h=app.state();
                let phase=h.live.phase(app.c.limits.tls_warn_before_s);
                if warning!=Some(phase){
                    if phase!="healthy"{tracing::warn!(phase,usable=h.live.usable(),"check certificate issuance or renewal")}
                    warning=Some(phase);
                }
                if now()/1000<h.live.next {continue}
            }
            _=rx.recv()=>{
                tokio::time::sleep(ms(app.c.limits.reload_debounce_ms)).await;
                let _=rx.try_recv();
            }
        }
        tokio::select! {_=app.stop.cancelled()=>break,_=rescan(&app)=>{}}
        app.state().live.next = now() / 1000 + app.c.limits.tls_reload_interval_s;
    }
}
