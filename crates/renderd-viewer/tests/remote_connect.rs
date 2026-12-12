//! A viewer reaches a host by its code through a rendezvous server on
//! loopback, as `renderd-viewer --rendezvous <server> --code <code>` does.

use std::sync::Arc;
use std::time::Duration;

use rcgen::generate_simple_self_signed;
use renderd_net::{cert_sha256_hex, QuicServer, ServerTlsConfig};
use renderd_rendezvous::{
    HostCode, HostRegistration, PathKind, RegistrationEvent, RendezvousLimits, RendezvousServer,
};
use renderd_viewer::remote::{connect, RemoteRoute};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

const WAIT: Duration = Duration::from_secs(15);

fn cert() -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
    let generated = generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    (
        CertificateDer::from(generated.cert.der().to_vec()),
        PrivateKeyDer::Pkcs8(generated.key_pair.serialize_der().into()),
    )
}

#[tokio::test]
async fn test_viewer_reaches_a_host_by_its_code() {
    let (server_cert, server_key) = cert();
    let pin = cert_sha256_hex(&server_cert);
    let server = Arc::new(
        RendezvousServer::new(
            "127.0.0.1:0".parse().unwrap(),
            ServerTlsConfig::for_rendezvous(vec![server_cert], server_key).unwrap(),
            RendezvousLimits::default(),
            None,
        )
        .unwrap(),
    );
    let server_addr = server.local_addr().unwrap();
    let running = Arc::clone(&server);
    tokio::spawn(async move { running.run().await });

    let (cert, key) = cert();
    let host = Arc::new(
        QuicServer::bind(
            "127.0.0.1:0".parse().unwrap(),
            ServerTlsConfig::from_cert(vec![cert], key, None).unwrap(),
        )
        .unwrap(),
    );
    let host_addr = host.local_addr().unwrap();
    let route = RemoteRoute {
        server: format!("localhost:{}", server_addr.port()),
        pin_sha256: Some(pin),
        code: HostCode::generate().unwrap(),
        relay_allowed: true,
    };
    let target = renderd_rendezvous::RendezvousTarget::resolve(&route.server)
        .await
        .unwrap()
        .with_pin(route.pin_sha256.clone().unwrap());
    let mut registration =
        HostRegistration::start(Arc::clone(&host), target, route.code, vec![host_addr]);
    match tokio::time::timeout(WAIT, registration.next())
        .await
        .unwrap()
    {
        Some(RegistrationEvent::Registered { .. }) => {}
        other => panic!("expected Registered, got {other:?}"),
    }
    // Answer viewers the way renderd-host does: punch back.
    let punching = Arc::clone(&host);
    tokio::spawn(async move {
        while let Some(event) = registration.next().await {
            if let RegistrationEvent::Incoming(viewer) = event {
                punching.punch(&viewer.candidates()).await;
            }
        }
    });
    let accepting = Arc::clone(&host);
    let accept = tokio::spawn(async move { accepting.accept().await.unwrap() });

    let session = tokio::time::timeout(WAIT, connect(&route, 1350))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(session.path, PathKind::DirectPublic);
    assert_eq!(canonical(session.connection.remote_address()), host_addr);
    let host_side = tokio::time::timeout(WAIT, accept).await.unwrap().unwrap();
    assert_eq!(
        host_side.remote_address().port(),
        session.client.local_addr().unwrap().port()
    );
}

/// The address with an IPv4-mapped IPv6 address written as IPv4: the
/// endpoints listen dual-stack where the computer has IPv6.
const fn canonical(addr: std::net::SocketAddr) -> std::net::SocketAddr {
    std::net::SocketAddr::new(addr.ip().to_canonical(), addr.port())
}
