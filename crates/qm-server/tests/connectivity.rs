// Transport-only proof. The browser suite exercises the authenticated service.
use wtransport::{ClientConfig, Endpoint, Identity, ServerConfig};
#[tokio::test]
async fn datagrams_cross_two_real_connections() {
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        let id = Identity::self_signed(["127.0.0.1"]).unwrap();
        let pin = id.certificate_chain().as_slice()[0].hash();
        let server = Endpoint::server(
            ServerConfig::builder()
                .with_bind_address("127.0.0.1:0".parse().unwrap())
                .with_identity(id)
                .build(),
        )
        .unwrap();
        let url = format!("https://{}/v1/transport", server.local_addr().unwrap());
        let client = Endpoint::client(
            ClientConfig::builder()
                .with_bind_default()
                .with_server_certificate_hashes([pin])
                .build(),
        )
        .unwrap();
        let pair = || async {
            let (remote, local) = tokio::join!(client.connect(&url), async {
                server.accept().await.await.unwrap().accept().await.unwrap()
            });
            (remote.unwrap(), local)
        };
        let (a, x) = pair().await;
        let (b, y) = pair().await;
        a.send_datagram(b"probe").unwrap();
        y.send_datagram(&*x.receive_datagram().await.unwrap())
            .unwrap();
        assert_eq!(&*b.receive_datagram().await.unwrap(), b"probe");
        b.send_datagram(b"echo").unwrap();
        x.send_datagram(&*y.receive_datagram().await.unwrap())
            .unwrap();
        assert_eq!(&*a.receive_datagram().await.unwrap(), b"echo");
    })
    .await
    .unwrap();
}
