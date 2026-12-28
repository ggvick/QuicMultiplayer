//! Source-independent TLS identity. No PEM or decoded private bytes in status.
use crate::config::secret;
use anyhow::{Context, Result, anyhow, ensure};
use qm_core::Variables;
use rustls::{
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, pem::PemObject},
    sign::CertifiedKey,
};
use std::{
    fs::OpenOptions,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Component, Path},
    sync::Arc,
};
use zeroize::Zeroizing;

pub const LIMIT: usize = 4 * 1024 * 1024;
pub fn path(value: &str) -> Result<&Path> {
    let path = Path::new(value);
    ensure!(
        path.is_absolute()
            && path.file_name().is_some()
            && !value.starts_with("//")
            && !path.components().any(|part| part == Component::ParentDir)
            && !value.chars().any(char::is_control),
        "use an absolute local file path without parent traversal"
    );
    Ok(path)
}

pub fn read(value: &str, name: &str, pending: bool) -> Result<Zeroizing<Vec<u8>>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path(value).with_context(|| format!("invalid {name}"))?)
    {
        Ok(f) => f,
        Err(e) if pending && e.kind() == std::io::ErrorKind::NotFound => {
            let parent = path(value)?.parent().unwrap();
            ensure!(
                std::fs::read_dir(parent).is_ok(),
                "{name} missing directory or permission denied, mount the dedicated parent with matching UID"
            );
            return Ok(Zeroizing::new(Vec::new()));
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            anyhow::bail!("{name} permission denied, check numeric UID and directory traversal")
        }
        Err(_) => anyhow::bail!("cannot open {name}, check the read-only mount and path"),
    };
    let meta = file
        .metadata()
        .map_err(|_| anyhow!("cannot inspect {name}"))?;
    ensure!(
        meta.is_file() && meta.len() <= LIMIT as u64,
        "{name} must be a regular file at most 4 MiB"
    );
    let mut bytes = Zeroizing::new(Vec::with_capacity(meta.len() as usize));
    file.take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow!("cannot read {name}, check mount permissions"))?;
    ensure!(bytes.len() <= LIMIT, "{name} exceeds 4 MiB");
    Ok(bytes)
}

pub struct Identity {
    pub key: Arc<CertifiedKey>,
    pub start: i64,
    pub expiry: i64,
    pub names: Vec<String>,
}
impl Identity {
    pub fn valid(&self) -> bool {
        (self.start..self.expiry).contains(&((crate::now() / 1000) as i64))
    }
}
#[allow(deprecated)]
pub fn provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

pub fn parse(chain: &[u8], key: &[u8], hosts: &[String], exact: bool) -> Result<Identity> {
    ensure!(
        chain.len() <= 262144 && key.len() <= 32768,
        "TLS chain exceeds 256 KiB or key exceeds 32 KiB"
    );
    let certs = CertificateDer::pem_slice_iter(chain)
        .take(17)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| anyhow!("invalid TLS chain PEM"))?;
    ensure!(
        (1..=16).contains(&certs.len()),
        "expected 1–16 leaf-first certificates"
    );
    let mut start = i64::MIN;
    let mut expiry = i64::MAX;
    let mut names = Vec::new();
    let mut issuer = None;
    for (index, der) in certs.iter().enumerate() {
        let (rest, x) = x509_parser::parse_x509_certificate(der)
            .map_err(|_| anyhow!("malformed TLS certificate"))?;
        ensure!(
            rest.is_empty()
                && issuer
                    .as_ref()
                    .is_none_or(|n: &Vec<u8>| n == x.subject().as_raw()),
            "invalid leaf-first chain order"
        );
        issuer = Some(x.issuer().as_raw().to_vec());
        start = start.max(x.validity().not_before.timestamp());
        expiry = expiry.min(x.validity().not_after.timestamp());
        if index == 0 {
            let leaf =
                webpki::EndEntityCert::try_from(der).map_err(|_| anyhow!("invalid TLS leaf"))?;
            let san = x
                .subject_alternative_name()
                .ok()
                .flatten()
                .ok_or_else(|| anyhow!("certificate needs subject alternative names"))?;
            for name in &san.value.general_names {
                if let x509_parser::extensions::GeneralName::DNSName(s) = name {
                    names.push(s.to_ascii_lowercase());
                }
            }
            names.sort();
            for host in hosts {
                let name = ServerName::try_from(host.as_str())
                    .map_err(|_| anyhow!("invalid endpoint hostname"))?;
                ensure!(
                    leaf.verify_is_valid_for_subject_name(&name).is_ok()
                        && (!exact || names.contains(host)),
                    "SAN mismatch, issue an exact certificate for every QM TLS endpoint"
                );
            }
        }
    }
    let mut keys = PrivateKeyDer::pem_slice_iter(key);
    let key = keys
        .next()
        .and_then(Result::ok)
        .ok_or_else(|| anyhow!("expected unencrypted TLS key PEM"))?;
    ensure!(keys.next().is_none(), "ambiguous TLS keys");
    let certified = CertifiedKey::from_der(certs, key, &provider())
        .map_err(|_| anyhow!("TLS key unsupported or mismatched, replace the pair"))?;
    certified
        .keys_match()
        .map_err(|_| anyhow!("cannot confirm TLS key match"))?;
    Ok(Identity {
        key: Arc::new(certified),
        start,
        expiry,
        names,
    })
}

pub struct Source {
    pub mode: &'static str,
    pub resolver: Option<String>,
    pub hosts: Vec<String>,
}
impl Source {
    pub fn load(v: &Variables, hosts: Vec<String>) -> Result<(Self, Option<Identity>)> {
        match v["QM_TLS_SOURCE"].as_str() {
            "pem" => {
                ensure!(
                    [
                        "QM_TRAEFIK_ACME_FILE",
                        "QM_TRAEFIK_RESOLVER",
                        "QM_TRAEFIK_DOMAIN"
                    ]
                    .iter()
                    .all(|k| v[*k].is_empty()),
                    "clear Traefik inputs in pem mode"
                );
                let id = parse(
                    &secret(v, "QM_TLS_CERT")?,
                    &secret(v, "QM_TLS_KEY")?,
                    &hosts,
                    false,
                )?;
                ensure!(
                    id.valid(),
                    "TLS certificate expired or not yet valid, renew the chain and check the clock"
                );
                Ok((
                    Self {
                        mode: "pem",
                        resolver: None,
                        hosts,
                    },
                    Some(id),
                ))
            }
            "traefik_acme" => {
                ensure!(
                    [
                        "QM_TLS_CERT",
                        "QM_TLS_CERT_FILE",
                        "QM_TLS_KEY",
                        "QM_TLS_KEY_FILE"
                    ]
                    .iter()
                    .all(|k| v[*k].is_empty()),
                    "clear all PEM inputs for traefik_acme"
                );
                let resolver = &v["QM_TRAEFIK_RESOLVER"];
                ensure!(
                    qm_core::valid_id(resolver),
                    "QM_TRAEFIK_RESOLVER requires a name of 1–96 letters, digits, - or _"
                );
                let domain = &v["QM_TRAEFIK_DOMAIN"];
                ensure!(
                    (domain.is_empty() || domain.eq_ignore_ascii_case(&hosts[0]))
                        && hosts.iter().all(|s| matches!(
                            ServerName::try_from(s.as_str()),
                            Ok(ServerName::DnsName(_))
                        ) && !s.ends_with('.')),
                    "QM_TRAEFIK_DOMAIN must match the WebTransport DNS hostname and QM TLS endpoints must use DNS"
                );
                let bytes = read(&v["QM_TRAEFIK_ACME_FILE"], "QM_TRAEFIK_ACME_FILE", true)?;
                let id = crate::traefik::select(&bytes, resolver, &hosts)?;
                Ok((
                    Self {
                        mode: "traefik_acme",
                        resolver: Some(resolver.clone()),
                        hosts,
                    },
                    id,
                ))
            }
            _ => anyhow::bail!("QM_TLS_SOURCE must be pem or traefik_acme"),
        }
    }
}
