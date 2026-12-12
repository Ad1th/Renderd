//! The viewer's path choice on loopback: a direct LAN or public address when
//! one answers, the relay when none does.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use rcgen::generate_simple_self_signed;
use renderd_net::{cert_sha256_hex, ClientTlsConfig, QuicClient, QuicServer, ServerTlsConfig};
use renderd_rendezvous::protocol::RELAY_BIND_MAGIC;
use renderd_rendezvous::{
    dial_host, DialOptions, HostCode, HostRegistration, PathKind, PeerInfo, RegistrationEvent,
    RelayOffer, RendezvousError, RendezvousLimits, RendezvousServer, RendezvousTarget,
    ViewerRendezvous,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::UdpSocket;

const WAIT: Duration = Duration::from_secs(10);

fn cert() -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
    let generated = generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    (
        CertificateDer::from(generated.cert.der().to_vec()),
        PrivateKeyDer::Pkcs8(generated.key_pair.serialize_der().into()),
    )
}

fn start_host(bind: &str) -> Arc<QuicServer> {
    let (cert, key) = cert();
    let tls = ServerTlsConfig::from_cert(vec![cert], key, None).unwrap();
    Arc::new(QuicServer::bind(bind.parse().unwrap(), tls).unwrap())
}

fn options() -> DialOptions {
    let mut options = DialOptions::new(
        ClientTlsConfig::with_insecure_skip_verify().unwrap(),
        "renderd-host",
        1350,
    );
    options.direct_timeout = Duration::from_millis(700);
    options
}

/// A UDP port nothing listens on.
fn dead_addr() -> SocketAddr {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.local_addr().unwrap()
}

/// A minimal relay: the first two sockets that send the bind packet are
/// paired, and every other datagram from one goes to the other.
async fn start_relay(token: [u8; 16]) -> SocketAddr {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    tokio::spawn(async move {
        let mut bound: Vec<SocketAddr> = Vec::new();
        let mut buf = vec![0_u8; 2048];
        loop {
            let Ok((len, from)) = socket.recv_from(&mut buf).await else {
                return;
            };
            let packet = &buf[..len];
            if len == 24 && &packet[..8] == RELAY_BIND_MAGIC {
                if packet[8..] == token && !bound.contains(&from) && bound.len() < 2 {
                    bound.push(from);
                }
                continue;
            }
            if bound.len() == 2 && bound.contains(&from) {
                let to = if bound[0] == from { bound[1] } else { bound[0] };
                let _ = socket.send_to(packet, to).await;
            }
        }
    });
    addr
}

#[tokio::test]
async fn test_viewer_takes_the_lan_path_after_meeting_the_host() {
    let (cert, key) = cert();
    let pin = cert_sha256_hex(&cert);
    let tls = ServerTlsConfig::for_rendezvous(vec![cert], key).unwrap();
    let server = Arc::new(
        RendezvousServer::new(
            "127.0.0.1:0".parse().unwrap(),
            tls,
            RendezvousLimits::default(),
            None,
        )
        .unwrap(),
    );
    let target = RendezvousTarget::new(server.local_addr().unwrap(), "localhost").with_pin(pin);
    let running = Arc::clone(&server);
    tokio::spawn(async move { running.run().await });

    // The server sees 127.0.0.1. Use a distinct, reachable LAN candidate.
    // macOS does not assign 127.0.0.2 to loopback by default.
    let host = start_host("0.0.0.0:0");
    let bound = host.local_addr().unwrap();
    let lan = if bound.is_ipv6() {
        SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, bound.port()))
    } else {
        SocketAddr::from(([127, 0, 0, 2], bound.port()))
    };
    let code = HostCode::generate().unwrap();
    let mut registration =
        HostRegistration::start(Arc::clone(&host), target.clone(), code, vec![lan]);
    match tokio::time::timeout(WAIT, registration.next())
        .await
        .unwrap()
    {
        Some(RegistrationEvent::Registered { .. }) => {}
        other => panic!("expected Registered, got {other:?}"),
    }

    let accepting = Arc::clone(&host);
    let accept = tokio::spawn(async move { accepting.accept().await.unwrap() });

    let viewer = QuicClient::bind_ephemeral().unwrap();
    let peer = ViewerRendezvous::connect(&viewer, &target, &code, Vec::new())
        .await
        .unwrap();
    assert_eq!(peer.host_local_addrs, vec![lan]);

    // The host punches back, as renderd-host does on Incoming.
    match tokio::time::timeout(WAIT, registration.next())
        .await
        .unwrap()
    {
        Some(RegistrationEvent::Incoming(incoming)) => {
            let punching = Arc::clone(&host);
            tokio::spawn(async move { punching.punch(&incoming.candidates()).await });
        }
        other => panic!("expected Incoming, got {other:?}"),
    }

    let (session, path) = tokio::time::timeout(WAIT, dial_host(&viewer, &peer, &options()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(path, PathKind::DirectLan);
    assert_eq!(canonical(session.remote_address()), lan);
    let host_side = tokio::time::timeout(WAIT, accept).await.unwrap().unwrap();
    assert_eq!(
        host_side.remote_address().port(),
        viewer.local_addr().unwrap().port()
    );
}

#[tokio::test]
async fn test_viewer_takes_the_public_path_when_the_lan_address_is_dead() {
    let host = start_host("127.0.0.1:0");
    let public = host.local_addr().unwrap();
    let accepting = Arc::clone(&host);
    let accept = tokio::spawn(async move { accepting.accept().await.unwrap() });

    let peer = PeerInfo {
        host_reflexive: public,
        host_local_addrs: vec![dead_addr()],
        relay: None,
    };
    let viewer = QuicClient::bind_ephemeral().unwrap();
    let (_session, path) = tokio::time::timeout(WAIT, dial_host(&viewer, &peer, &options()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(path, PathKind::DirectPublic);
    tokio::time::timeout(WAIT, accept).await.unwrap().unwrap();
}

#[tokio::test]
async fn test_viewer_falls_back_to_the_relay() {
    let token = [0x42; 16];
    let relay_addr = start_relay(token).await;
    let offer = RelayOffer::new(relay_addr, token);

    // The host binds its session port to the relay, as renderd-host does on
    // Incoming, and its addresses are unreachable for the viewer.
    let host = start_host("127.0.0.1:0");
    host.send_raw(relay_addr, &offer.bind_packet().unwrap())
        .await
        .unwrap();
    let accepting = Arc::clone(&host);
    let accept = tokio::spawn(async move { accepting.accept().await.unwrap() });

    let peer = PeerInfo {
        host_reflexive: dead_addr(),
        host_local_addrs: vec![dead_addr()],
        relay: Some(offer),
    };
    let viewer = QuicClient::bind_ephemeral().unwrap();
    let (session, path) = tokio::time::timeout(WAIT, dial_host(&viewer, &peer, &options()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(path, PathKind::Relay);
    assert_eq!(canonical(session.remote_address()), relay_addr);
    let host_side = tokio::time::timeout(WAIT, accept).await.unwrap().unwrap();
    assert_eq!(canonical(host_side.remote_address()), relay_addr);
}

#[tokio::test]
async fn test_no_relay_when_it_is_turned_off() {
    let peer = PeerInfo {
        host_reflexive: dead_addr(),
        host_local_addrs: Vec::new(),
        relay: Some(RelayOffer::new(dead_addr(), [7; 16])),
    };
    let mut options = options();
    options.relay_allowed = false;
    let viewer = QuicClient::bind_ephemeral().unwrap();
    let err = tokio::time::timeout(WAIT, dial_host(&viewer, &peer, &options))
        .await
        .unwrap()
        .unwrap_err();
    assert!(matches!(err, RendezvousError::Unreachable(_)), "{err}");
}

/// The address with an IPv4-mapped IPv6 address written as IPv4: the
/// endpoints listen dual-stack where the computer has IPv6.
const fn canonical(addr: std::net::SocketAddr) -> std::net::SocketAddr {
    std::net::SocketAddr::new(addr.ip().to_canonical(), addr.port())
}
