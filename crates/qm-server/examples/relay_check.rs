//! Test driver. Reads tickets from a pipe, never arguments or logs.
use anyhow::{Result, ensure};
use rustls::pki_types::{CertificateDer, pem::PemObject};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::AsyncBufReadExt;
use wtransport::{ClientConfig, Connection, Endpoint, endpoint::ConnectOptions};

#[derive(Debug)]
struct V4;
impl wtransport::config::DnsResolver for V4 {
    fn resolve(&self, name: &str) -> std::pin::Pin<Box<dyn wtransport::config::DnsLookupFuture>> {
        let name = name.to_owned();
        Box::pin(async move { Ok(tokio::net::lookup_host(name).await?.find(|a| a.is_ipv4())) })
    }
}
async fn auth(c: &Connection, ticket: &str) -> Result<()> {
    let (mut tx, mut rx) = c.open_bi().await?.await?;
    let mut frame = (ticket.len() as u16).to_be_bytes().to_vec();
    frame.extend_from_slice(ticket.as_bytes());
    tx.write_all(&frame).await?;
    tx.finish().await?;
    let mut response = [0];
    rx.read_exact(&mut response).await?;
    ensure!(response == [49], "authentication failed");
    Ok(())
}
async fn receive(c: &Connection) -> Result<Value> {
    Ok(serde_json::from_slice(&c.receive_datagram().await?)?)
}
async fn connect() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let url = args.next().unwrap();
    let ca = args.next().unwrap();
    let mut roots = rustls::RootCertStore::empty();
    for cert in CertificateDer::pem_file_iter(ca)? {
        roots.add(cert?)?
    }
    #[allow(deprecated)]
    let mut tls = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::ring::default_provider().into(),
    )
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_root_certificates(roots)
    .with_no_client_auth();
    tls.alpn_protocols = vec![wtransport::tls::WEBTRANSPORT_ALPN.to_vec()];
    tls.resumption = rustls::client::Resumption::disabled();
    let endpoint = Endpoint::client(
        ClientConfig::builder()
            .with_bind_default()
            .with_custom_tls(tls)
            .dns_resolver(V4)
            .build(),
    )?;
    let request = || {
        ConnectOptions::builder(&url)
            .add_header("origin", "https://localhost:9443")
            .build()
    };
    let a = endpoint.connect(request()).await?;
    if let Some(file) = args.next() {
        ensure!(
            a.peer_identity().unwrap().as_slice()[0].der()
                == CertificateDer::from_pem_file(file)?.as_ref(),
            "wrong leaf"
        );
        println!("verified");
        return Ok(());
    }
    let b = endpoint.connect(request()).await?;
    let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
    let input: Value = serde_json::from_str(&lines.next_line().await?.unwrap())?;
    let generation = &input["generation"];
    let peers = [&a, &b];
    let mut proofs = Vec::new();
    for (i, c) in peers.iter().enumerate() {
        auth(c, input["tickets"][i].as_str().unwrap()).await?;
        let nonce = qm_core::random_id();
        c.send_datagram(serde_json::to_vec(&json!({
            "kind":"probe","nonce":nonce,"generation":generation,
            "transport_generation":input["transports"][i]
        }))?)?;
        let response = receive(c).await?;
        ensure!(response["kind"] == "echo" && response["nonce"] == nonce);
        proofs.push(response["challenge"].clone());
    }
    // Private pipe back to the HTTPS client. Never log this response.
    println!("{}", json!(proofs));
    let mut seq = 0;
    let mut transports = Value::Null;
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else { break };
                transports=serde_json::from_str(&line)?;
                seq+=1;
                for (i,c) in peers.iter().enumerate() {
                    c.send_datagram(serde_json::to_vec(&json!({
                        "kind":"input","input":{"seq":seq,"data":i},"generation":generation,
                        "transport_generation":transports[i]
                    }))?)?;
                    let data=receive(peers[1-i]).await?;
                    ensure!(data["from"]==i && data["input"]["seq"]==seq && data["input"]["data"]==i);
                }
                println!("delivered");
            }
            _ = tokio::time::sleep(Duration::from_millis(750)), if !transports.is_null() => {
                for (i,c) in peers.iter().enumerate() {
                    let nonce=qm_core::random_id();
                    c.send_datagram(serde_json::to_vec(&json!({
                        "kind":"probe","nonce":nonce,"generation":generation,
                        "transport_generation":transports[i]
                    }))?)?;
                    let response=receive(c).await?;
                    ensure!(response["nonce"]==nonce);
                    c.send_datagram(serde_json::to_vec(&json!({
                        "kind":"echo","challenge":response["challenge"],"generation":generation,
                        "transport_generation":transports[i]
                    }))?)?;
                }
            }
        }
    }
    Ok(())
}
#[tokio::main]
async fn main() {
    if !matches!(
        tokio::time::timeout(Duration::from_secs(60), connect()).await,
        Ok(Ok(()))
    ) {
        eprintln!("relay verification failed");
        std::process::exit(1)
    }
}
