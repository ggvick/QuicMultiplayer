//! Traefik OSS v3 file storage. Borrow resolver objects as raw slices. Serde
//! skips Account and all other unmodeled fields, including account secrets.
use crate::cert::{self, Identity};
use anyhow::{Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use zeroize::Zeroizing;

struct Store<'a>(Vec<(&'a str, &'a RawValue)>);
impl<'de> Deserialize<'de> for Store<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Entries;
        impl<'de> Visitor<'de> for Entries {
            type Value = Store<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("resolver map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                while let Some((name, value)) = map.next_entry::<&str, &RawValue>()? {
                    if entries.len() >= 64 || entries.iter().any(|(k, _)| *k == name) {
                        return Err(serde::de::Error::custom("invalid resolver map"));
                    }
                    entries.push((name, value));
                }
                Ok(Store(entries))
            }
        }
        d.deserialize_map(Entries)
    }
}
// Bound allocation even for a dense array of nulls in a small file.
struct Records<'a>(Vec<&'a RawValue>);
impl<'a, 'de: 'a> Deserialize<'de> for Records<'a> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Array;
        impl<'de> Visitor<'de> for Array {
            type Value = Records<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("certificate array")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut array: A) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = array.next_element()? {
                    if values.len() >= 256 {
                        return Err(serde::de::Error::custom("too many certificates"));
                    }
                    values.push(value);
                }
                Ok(Records(values))
            }
        }
        d.deserialize_seq(Array)
    }
}
#[derive(Deserialize)]
struct Resolver<'a> {
    #[serde(rename = "Certificates", borrow)]
    certs: Option<Records<'a>>,
}
#[derive(Deserialize)]
struct Entry<'a> {
    domain: Domain,
    certificate: &'a str,
    key: &'a str,
}
#[derive(Deserialize)]
struct Domain {
    main: String,
    #[serde(default)]
    sans: Vec<String>,
}
fn decode(value: &str) -> Result<Zeroizing<Vec<u8>>> {
    STANDARD
        .decode(value)
        .map(Zeroizing::new)
        .map_err(|_| anyhow!("invalid base64 in selected TLS pair, check Traefik storage"))
}
pub fn select(bytes: &[u8], resolver: &str, hosts: &[String]) -> Result<Option<Identity>> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    let Store(entries) = serde_json::from_slice(bytes).map_err(|_| {
        anyhow!("invalid or duplicate resolver JSON, check Traefik store (max 64 resolvers)")
    })?;
    if entries.is_empty() {
        return Ok(None);
    }
    let raw = entries
        .iter()
        .find(|(key, _)| *key == resolver)
        .ok_or_else(|| anyhow!("resolver missing, check QM_TRAEFIK_RESOLVER and dedicated mount"))?
        .1;
    let r: Resolver = serde_json::from_str(raw.get())
        .map_err(|_| anyhow!("invalid Traefik resolver object (max 256 certificates)"))?;
    let entries = r.certs.map(|records| records.0).unwrap_or_default();
    if entries.is_empty() {
        return Ok(None);
    }
    let mut selected: Option<(Vec<String>, Identity)> = None;
    let mut dates = std::collections::HashSet::new();
    for raw in entries {
        let e: Entry = serde_json::from_str(raw.get())
            .map_err(|_| anyhow!("invalid Traefik certificate record"))?;
        let mut names = e.domain.sans;
        ensure!(names.len() <= 100, "too many Traefik SANs");
        names.push(e.domain.main);
        for n in &mut names {
            n.make_ascii_lowercase()
        }
        if !names.contains(&hosts[0]) {
            continue;
        }
        names.sort();
        names.dedup();
        let id = cert::parse(&decode(e.certificate)?, &decode(e.key)?, hosts, true)?;
        ensure!(
            dates.insert((id.start, id.expiry)),
            "duplicate or tied Traefik identities, remove ambiguous records"
        );
        if let Some((identity, prev)) = &selected {
            ensure!(
                *identity == names && id.names == prev.names,
                "ambiguous matching identities, use a dedicated QM certificate"
            );
            if (prev.valid(), prev.start, prev.expiry) >= (id.valid(), id.start, id.expiry) {
                continue;
            }
        }
        selected = Some((names, id));
    }
    let (_, id) = selected.ok_or_else(|| {
        anyhow!("no exact Traefik certificate, request the relay hostname explicitly (wildcards disabled)")
    })?;
    ensure!(
        id.valid(),
        "selected certificate expired or not yet valid, check renewal and clock"
    );
    Ok(Some(id))
}

#[test]
fn pending_is_distinct_from_a_missing_or_duplicate_resolver() {
    let hosts = vec!["qm.example.com".to_owned()];
    for input in [
        "",
        "{}",
        "{\"ours\":{\"Account\":{\"PrivateKey\":\"NOT_BASE64\"},\"Certificates\":null}}",
    ] {
        assert!(matches!(select(input.as_bytes(), "ours", &hosts), Ok(None)));
    }
    for input in [
        "{",
        "{\"other\":{}}",
        "{\"ours\":{},\"ours\":{}}",
        "{\"ours\":{\"Certificates\":5}}",
    ] {
        assert!(select(input.as_bytes(), "ours", &hosts).is_err());
    }
}
