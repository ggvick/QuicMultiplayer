use crate::cert::{self, Identity, Source};
use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ipnet::IpNet;
use jsonwebtoken::DecodingKey;
use p256::pkcs8::DecodePublicKey;
use qm_core::{Game, Limits, Variables, valid_id};
use std::{collections::HashMap, net::SocketAddr};
use url::Url;
use zeroize::{Zeroize, Zeroizing};

pub struct Config {
    pub http: SocketAddr,
    pub quic: SocketAddr,
    pub proxy: bool,
    pub trusted: Vec<IpNet>,
    pub origins: Vec<String>,
    pub metrics: bool,
    pub source: Source,
    pub files: Vec<std::path::PathBuf>,
    pub identity: Option<Identity>,
    pub compact: bool,
    pub level: tracing::Level,
    pub json: bool,
    pub keys: HashMap<(String, String), DecodingKey>,
    pub limits: Limits,
    pub games: HashMap<String, Game>,
    pub info: qm_protocol::Info,
}
pub fn reference() -> Vec<(String, String, String, String)> {
    let mut rows = Limits::reference();
    for (name, default, kind, rule) in [
        (
            "HTTP_BIND",
            "127.0.0.1:8443",
            "socket",
            "TCP, port 1024–65535",
        ),
        (
            "QUIC_BIND",
            "127.0.0.1:8443",
            "socket",
            "UDP, port 1024–65535",
        ),
        (
            "HTTPS_URL",
            "https://localhost:8443",
            "URL",
            "canonical HTTPS origin",
        ),
        (
            "WT_URL",
            "https://127.0.0.1:8443/v2/transport",
            "URL",
            "HTTPS with /v2/transport",
        ),
        (
            "AUDIENCE",
            "qm",
            "string",
            "public identifier, 1–256 UTF-8 bytes",
        ),
        ("PROXY", "false", "bool", "true requires trusted CIDRs"),
        ("TRUSTED_CIDRS", "", "CSV", "IP networks, no /0"),
        (
            "ORIGINS",
            "https://localhost:9443",
            "CSV",
            "exact HTTPS origins",
        ),
        ("STUN_URLS", "", "CSV", "public stun:host[:port] only"),
        ("TLS_SOURCE", "pem", "enum", "pem or traefik_acme"),
        (
            "TRAEFIK_ACME_FILE",
            "",
            "absolute path",
            "required for traefik_acme only, dedicated JSON up to 4 MiB",
        ),
        (
            "TRAEFIK_RESOLVER",
            "",
            "string",
            "required for traefik_acme only, 1–96 ASCII alphanumeric, dash or underscore",
        ),
        (
            "TRAEFIK_DOMAIN",
            "",
            "DNS name",
            "defaults to WebTransport host, traefik_acme only",
        ),
        ("TUI_COMPACT", "false", "bool", "compact initial layout"),
        (
            "TLS_CERT",
            "",
            "base64 PEM",
            "leaf-first chain in pem mode, required unless file",
        ),
        (
            "TLS_KEY",
            "",
            "base64 PEM",
            "TLS private key in pem mode, required unless file",
        ),
        (
            "GAMES_JSON",
            "",
            "JSON",
            "1–1024 games, required unless file",
        ),
        (
            "LOG_LEVEL",
            "info",
            "enum",
            "error, warn, info, debug, trace",
        ),
        ("LOG_FORMAT", "json", "enum", "json, text"),
        ("METRICS", "false", "bool", "loopback /metrics"),
    ] {
        rows.push((
            format!("QM_{name}"),
            default.into(),
            kind.into(),
            rule.into(),
        ));
        if matches!(name, "TLS_CERT" | "TLS_KEY" | "GAMES_JSON") {
            rows.push((
                format!("QM_{name}_FILE"),
                String::new(),
                "path".into(),
                "absolute path, raw PEM or JSON up to 4 MiB, exclusive with inline".into(),
            ));
        }
    }
    rows
}
fn list(s: &str) -> Vec<String> {
    if s.is_empty() {
        vec![]
    } else {
        s.split(',').map(str::to_owned).collect()
    }
}
fn origin(s: &str) -> bool {
    Url::parse(s).is_ok_and(|u| {
        u.scheme() == "https" && !s.contains('*') && u.origin().ascii_serialization() == s
    })
}
fn stun_url(s: &str) -> bool {
    let Some(host) = s.strip_prefix("stun:") else {
        return false;
    };
    // These strings are returned verbatim to unauthenticated browsers.
    let Ok(a) = host.parse::<axum::http::uri::Authority>() else {
        return false;
    };
    let name = a.host();
    let suffix = &host[name.len()..];
    !host.contains('@')
        && (suffix.is_empty() || a.port_u16().is_some_and(|port| port > 0))
        && rustls::pki_types::ServerName::try_from(name.trim_matches(['[', ']'])).is_ok()
}
pub fn secret(v: &Variables, key: &str) -> Result<Zeroizing<Vec<u8>>> {
    let file = &v[&format!("{key}_FILE")];
    ensure!(
        file.is_empty() != v[key].is_empty(),
        "provide exactly one of {key} or {key}_FILE"
    );
    if !file.is_empty() {
        ensure!(file.starts_with('/'), "{key}_FILE needs absolute path");
        return cert::read(file, &format!("{key}_FILE"), false);
    }
    if key == "QM_GAMES_JSON" {
        Ok(Zeroizing::new(v[key].as_bytes().to_vec()))
    } else {
        STANDARD
            .decode(&v[key])
            .map(Zeroizing::new)
            .map_err(|_| anyhow!("{key} expected base64 PEM"))
    }
}
impl Config {
    pub fn load() -> Result<Self> {
        let mut vars: Variables = reference()
            .into_iter()
            .map(|(name, default, _, _)| (name, default))
            .collect();
        for (k, v) in std::env::vars_os() {
            let Some(k) = k.to_str().filter(|s| s.starts_with("QM_")) else {
                continue;
            };
            ensure!(vars.contains_key(k), "unknown QM setting, see qm reference");
            if !v.is_empty() {
                vars.insert(
                    k.into(),
                    v.into_string().map_err(|_| anyhow!("{k} invalid UTF-8"))?,
                );
            }
        }
        let result = Self::from_vars(&vars);
        for value in vars.values_mut() {
            value.zeroize()
        }
        result
    }
    fn from_vars(v: &Variables) -> Result<Self> {
        let compact = v["QM_TUI_COMPACT"]
            .parse()
            .context("QM_TUI_COMPACT expected boolean")?;
        let files = v
            .iter()
            .filter(|(key, value)| key.ends_with("_FILE") && !value.is_empty())
            .map(|(_, value)| std::path::PathBuf::from(value))
            .collect();
        let l = Limits::load(v).map_err(anyhow::Error::msg)?;
        ensure!(
            l.poll_ms + l.heartbeat_ms < l.reconnect_s * 1000,
            "QM_RECONNECT_S must exceed poll plus heartbeat"
        );
        ensure!(
            l.transition_ms >= l.probe_ms && l.probe_ms >= l.heartbeat_ms,
            "require QM_TRANSITION_MS >= QM_PROBE_MS >= QM_HEARTBEAT_MS"
        );
        ensure!(
            l.batch <= l.queue && l.event_bytes + 1024 <= l.request_bytes,
            "check QM_BATCH <= QM_QUEUE and QM_EVENT_BYTES + 1024 <= QM_REQUEST_BYTES"
        );
        let socket = |key: &str| -> Result<SocketAddr> {
            let a: SocketAddr = v[key]
                .parse()
                .with_context(|| format!("{key} expected IP:port"))?;
            ensure!(a.port() >= 1024, "{key} needs unprivileged port");
            Ok(a)
        };
        let http = socket("QM_HTTP_BIND")?;
        ensure!(
            http.port() as u64 != l.health_port,
            "QM_HEALTH_PORT conflicts with API"
        );
        let quic = socket("QM_QUIC_BIND")?;
        let proxy = v["QM_PROXY"]
            .parse::<bool>()
            .context("QM_PROXY expected boolean")?;
        let trusted = list(&v["QM_TRUSTED_CIDRS"])
            .iter()
            .map(|s| s.parse())
            .collect::<std::result::Result<Vec<IpNet>, _>>()
            .context("QM_TRUSTED_CIDRS expected networks")?;
        ensure!(
            proxy == !trusted.is_empty() && trusted.iter().all(|n| n.prefix_len() != 0),
            "set specific QM_TRUSTED_CIDRS only with QM_PROXY=true"
        );
        let origins = list(&v["QM_ORIGINS"]);
        ensure!(
            !origins.is_empty() && origins.iter().all(|s| origin(s)),
            "QM_ORIGINS requires canonical https origins"
        );
        let https = v["QM_HTTPS_URL"].clone();
        let transport = v["QM_WT_URL"].clone();
        ensure!(
            origin(&https) && transport.strip_suffix("/v2/transport").is_some_and(origin),
            "check QM_HTTPS_URL and QM_WT_URL canonical HTTPS endpoints"
        );
        let audience = v["QM_AUDIENCE"].clone();
        ensure!(
            audience.len() <= 256 && !audience.trim().is_empty(),
            "invalid QM_AUDIENCE"
        );
        let stun = list(&v["QM_STUN_URLS"]);
        ensure!(
            stun.iter().all(|s| stun_url(s)),
            "QM_STUN_URLS requires stun:host[:port]"
        );
        let games: Vec<Game> =
            serde_json::from_slice(&secret(v, "QM_GAMES_JSON")?).map_err(|e| {
                anyhow!(
                    "check QM_GAMES_JSON schema at line {} column {}",
                    e.line(),
                    e.column()
                )
            })?;
        ensure!(
            (1..=1024).contains(&games.len()),
            "QM_GAMES_JSON requires 1–1024 games"
        );
        let mut registry = HashMap::new();
        let mut keys = HashMap::new();
        let mut key_owners = HashMap::new();
        for g in games {
            ensure!(
                valid_id(&g.id)
                    && !registry.contains_key(&g.id)
                    && !g.keys.is_empty()
                    && (2..=l.max_players).contains(&(g.players as u64)),
                "QM_GAMES_JSON check unique ID, keys, players"
            );
            ensure!(
                !g.origins.is_empty() && g.origins.iter().all(|s| origins.contains(s)),
                "game origins must be in QM_ORIGINS"
            );
            let q = &g.quotas;
            for (value, cap) in [
                (q.rooms, l.max_rooms),
                (q.sessions, l.max_sessions),
                (q.inbound_bps, l.inbound_bps),
                (q.outbound_bps, l.outbound_bps),
                (q.rps, l.game_rps),
            ] {
                ensure!(
                    value.is_none_or(|n| n > 0 && n <= cap),
                    "game quotas must be positive and within global limits"
                );
            }
            for (kid, pem) in &g.keys {
                ensure!(
                    valid_id(kid)
                        && pem.matches("-----BEGIN").count() == 1
                        && !pem.contains("PRIVATE"),
                    "QM_GAMES_JSON requires valid kid and P-256 SPKI public key only"
                );
                let public = p256::PublicKey::from_public_key_pem(pem)
                    .map_err(|_| anyhow!("invalid P-256 SPKI public key"))?;
                // Compare parsed points so different PEM formatting cannot mask key reuse.
                let owner = key_owners
                    .entry(public.to_sec1_bytes())
                    .or_insert_with(|| g.id.clone());
                ensure!(owner == &g.id, "each game needs independent signing keys");
                let key = DecodingKey::from_ec_pem(pem.as_bytes())
                    .map_err(|_| anyhow!("invalid ES256 public key"))?;
                keys.insert((g.id.clone(), kid.clone()), key);
            }
            registry.insert(g.id.clone(), g);
        }
        let host = |url: &str| {
            Url::parse(url)
                .unwrap()
                .host_str()
                .unwrap()
                .trim_matches(['[', ']'])
                .to_owned()
        };
        let mut hosts = vec![host(&transport)];
        if !proxy && hosts[0] != host(&https) {
            hosts.push(host(&https))
        }
        let (source, identity) = Source::load(v, hosts).with_context(|| {
            format!(
                "{} certificate validation",
                match v["QM_TLS_SOURCE"].as_str() {
                    "pem" => "pem",
                    "traefik_acme" => "traefik_acme",
                    _ => "unknown source",
                }
            )
        })?;
        if let Some(public) = identity
            .as_ref()
            .and_then(|id| id.key.key.public_key())
            .and_then(|spki| p256::PublicKey::from_public_key_der(spki.as_ref()).ok())
        {
            ensure!(
                !key_owners.contains_key(&public.to_sec1_bytes()),
                "use separate TLS and game signing keys"
            );
        }
        let level = v["QM_LOG_LEVEL"].parse().context("invalid QM_LOG_LEVEL")?;
        let json = match v["QM_LOG_FORMAT"].as_str() {
            "json" => true,
            "text" => false,
            _ => anyhow::bail!("QM_LOG_FORMAT must be json or text"),
        };
        let metrics = v["QM_METRICS"]
            .parse()
            .context("QM_METRICS expected boolean")?;
        let info = qm_protocol::Info {
            version: qm_protocol::VERSION,
            relay_retry_ms: l.relay_retry_ms,
            boot: String::new(),
            https,
            transport,
            audience,
            stun,
            probe_ms: l.probe_ms,
            heartbeat_ms: l.heartbeat_ms,
            transition_ms: l.transition_ms,
            poll_ms: l.poll_ms,
            command_s: l.command_s,
            batch: l.batch,
            event_bytes: l.event_bytes,
            request_bytes: l.request_bytes,
            queue: l.queue,
            frame_bytes: l.frame_bytes,
        };
        Ok(Self {
            http,
            quic,
            proxy,
            trusted,
            origins,
            metrics,
            source,
            identity,
            files,
            compact,
            level,
            json,
            keys,
            limits: l,
            games: registry,
            info,
        })
    }
}
