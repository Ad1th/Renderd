//! A viewer reaches a host through the real relay when no direct path
//! works: real rendezvous server, real relay, real host and viewer QUIC.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use rcgen::generate_simple_self_signed;
use renderd_net::{cert_sha256_hex, ClientTlsConfig, QuicClient, QuicServer, ServerTlsConfig};
use renderd_relay::{Relay, RelayLimits, RelayStats};
use renderd_rendezvous::{
    dial_host, DialOptions, HostCode, HostRegistration, PathKind, PeerInfo, RegistrationEvent,
    RelayAllocator, RendezvousLimits, RendezvousServer, RendezvousTarget, ViewerRendezvous,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

const WAIT: Duration = Duration::from_secs(10);

fn cert() -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
    let generated = generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    (
        CertificateDer::from(generated.cert.der().to_vec()),
        PrivateKeyDer::Pkcs8(generated.key_pair.serialize_der().into()),
    )
}

/// A UDP port nothing listens on.
fn dead_addr() -> SocketAddr {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.local_addr().unwrap()
}

#[tokio::test]
async fn test_viewer_reaches_host_through_the_relay() {
    let relay = Relay::bind("127.0.0.1:0".parse().unwrap(), RelayLimits::default())
        .await
        .unwrap();
    let relay_addr = relay.local_addr().unwrap();
    let handle = relay.handle();
    tokio::spawn(async move { relay.run().await });

    let (server_cert, server_key) = cert();
    let pin = cert_sha256_hex(&server_cert);
    let tls = ServerTlsConfig::for_rendezvous(vec![server_cert], server_key).unwrap();
    let allocator: Arc<dyn RelayAllocator> = Arc::new(handle.clone());
    let server = Arc::new(
        RendezvousServer::new(
            "127.0.0.1:0".parse().unwrap(),
            tls,
            RendezvousLimits::default(),
            Some(allocator),
        )
        .unwrap(),
    );
    let target = RendezvousTarget::new(server.local_addr().unwrap(), "localhost").with_pin(pin);
    let running = Arc::clone(&server);
    tokio::spawn(async move { running.run().await });

    let (host_cert, host_key) = cert();
    let host_tls = ServerTlsConfig::from_cert(vec![host_cert], host_key, None).unwrap();
    let host = Arc::new(QuicServer::bind("127.0.0.1:0".parse().unwrap(), host_tls).unwrap());
    let code = HostCode::generate().unwrap();
    let mut registration = HostRegistration::start(Arc::clone(&host), target.clone(), code, vec![]);
    match tokio::time::timeout(WAIT, registration.next())
        .await
        .unwrap()
    {
        Some(RegistrationEvent::Registered { .. }) => {}
        other => panic!("expected Registered, got {other:?}"),
    }

    let viewer = QuicClient::bind_ephemeral().unwrap();
    let peer = ViewerRendezvous::connect(&viewer, &target, &code, Vec::new())
        .await
        .unwrap();
    let offer = peer.relay.clone().expect("the server offers the relay");
    assert_eq!(offer.addr, relay_addr);

    // The host binds its session port to the relay, as renderd-host does on
    // Incoming.
    let incoming = match tokio::time::timeout(WAIT, registration.next())
        .await
        .unwrap()
    {
        Some(RegistrationEvent::Incoming(incoming)) => incoming,
        other => panic!("expected Incoming, got {other:?}"),
    };
    assert_eq!(incoming.relay.as_ref(), Some(&offer));
    host.send_raw(relay_addr, &offer.bind_packet().unwrap())
        .await
        .unwrap();
    let accepting = Arc::clone(&host);
    let accept = tokio::spawn(async move { accepting.accept().await.unwrap() });

    // Every direct address is dead, so only the relay can work.
    let blocked = PeerInfo {
        host_reflexive: dead_addr(),
        host_local_addrs: vec![dead_addr()],
        relay: Some(offer),
    };
    let mut options = DialOptions::new(
        ClientTlsConfig::with_insecure_skip_verify().unwrap(),
        "renderd-host",
        1350,
    );
    options.direct_timeout = Duration::from_millis(700);
    let (session, path) = tokio::time::timeout(WAIT, dial_host(&viewer, &blocked, &options))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(path, PathKind::Relay);
    assert_eq!(canonical(session.remote_address()), relay_addr);
    let host_side = tokio::time::timeout(WAIT, accept).await.unwrap().unwrap();
    assert_eq!(canonical(host_side.remote_address()), relay_addr);
    assert_eq!(
        handle.stats(),
        RelayStats {
            pending: 0,
            paired: 1
        }
    );

    // Data flows both ways over the relayed session.
    let (mut send, mut recv) = session.open_bi().await.unwrap();
    send.write_all(b"ping").await.unwrap();
    send.finish().unwrap();
    let (mut host_send, mut host_recv) = tokio::time::timeout(WAIT, host_side.accept_bi())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(host_recv.read_to_end(64).await.unwrap(), b"ping");
    host_send.write_all(b"pong").await.unwrap();
    host_send.finish().unwrap();
    assert_eq!(
        tokio::time::timeout(WAIT, recv.read_to_end(64))
            .await
            .unwrap()
            .unwrap(),
        b"pong"
    );
}

/// The address with an IPv4-mapped IPv6 address written as IPv4: the
/// endpoints listen dual-stack where the computer has IPv6.
const fn canonical(addr: std::net::SocketAddr) -> std::net::SocketAddr {
    std::net::SocketAddr::new(addr.ip().to_canonical(), addr.port())
}
