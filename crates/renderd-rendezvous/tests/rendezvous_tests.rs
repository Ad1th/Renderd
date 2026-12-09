//! End-to-end rendezvous on loopback: a host registers from its session
//! endpoint, a viewer looks it up, both learn each other's address, and the
//! viewer then opens a direct Renderd session to the host.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use rcgen::generate_simple_self_signed;
use renderd_net::{cert_sha256_hex, ClientTlsConfig, QuicClient, QuicServer, ServerTlsConfig};
use renderd_rendezvous::ratelimit::Rate;
use renderd_rendezvous::{
    ErrorKind, HostCode, HostRegistration, RegistrationEvent, RelayAllocator, RendezvousError,
    RendezvousLimits, RendezvousServer, RendezvousTarget, ViewerRendezvous,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

const WAIT: Duration = Duration::from_secs(10);

struct FixedRelay(SocketAddr);

impl RelayAllocator for FixedRelay {
    fn allocate(&self) -> Option<([u8; 16], SocketAddr)> {
        Some(([0x5a; 16], self.0))
    }
}

fn cert() -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
    let generated = generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    (
        CertificateDer::from(generated.cert.der().to_vec()),
        PrivateKeyDer::Pkcs8(generated.key_pair.serialize_der().into()),
    )
}

/// Starts a rendezvous server and returns it with a pinned target for it.
fn start_server(
    limits: RendezvousLimits,
    relay: Option<Arc<dyn RelayAllocator>>,
) -> (Arc<RendezvousServer>, RendezvousTarget) {
    let (cert, key) = cert();
    let pin = cert_sha256_hex(&cert);
    let tls = ServerTlsConfig::for_rendezvous(vec![cert], key).unwrap();
    let server = Arc::new(
        RendezvousServer::new("127.0.0.1:0".parse().unwrap(), tls, limits, relay).unwrap(),
    );
    let target = RendezvousTarget::new(server.local_addr().unwrap(), "localhost").with_pin(pin);
    let running = Arc::clone(&server);
    tokio::spawn(async move { running.run().await });
    (server, target)
}

fn start_host() -> Arc<QuicServer> {
    let (cert, key) = cert();
    let tls = ServerTlsConfig::from_cert(vec![cert], key, None).unwrap();
    Arc::new(QuicServer::bind("127.0.0.1:0".parse().unwrap(), tls).unwrap())
}

async fn next_event(registration: &mut HostRegistration) -> RegistrationEvent {
    tokio::time::timeout(WAIT, registration.next())
        .await
        .expect("no registration event in time")
        .expect("registration task ended")
}

async fn wait_registered(registration: &mut HostRegistration) -> SocketAddr {
    match next_event(registration).await {
        RegistrationEvent::Registered { reflexive_addr } => reflexive_addr,
        other => panic!("expected Registered, got {other:?}"),
    }
}

#[tokio::test]
async fn test_host_and_viewer_meet_then_connect_directly() {
    let relay_addr: SocketAddr = "127.0.0.1:3478".parse().unwrap();
    let (rendezvous, target) = start_server(
        RendezvousLimits::default(),
        Some(Arc::new(FixedRelay(relay_addr))),
    );

    let host = start_host();
    let host_addr = host.local_addr().unwrap();
    let host_lan: SocketAddr = "192.168.7.20:9000".parse().unwrap();
    let code = HostCode::generate().unwrap();
    let mut registration =
        HostRegistration::start(Arc::clone(&host), target.clone(), code, vec![host_lan]);
    assert_eq!(wait_registered(&mut registration).await, host_addr);
    assert_eq!(rendezvous.host_count(), 1);

    // The viewer types the code in lower case, without the dash.
    let typed = HostCode::parse(&code.to_string().to_lowercase().replace('-', "")).unwrap();
    let viewer = QuicClient::bind_ephemeral().unwrap();
    let viewer_port = viewer.local_addr().unwrap().port();
    let viewer_lan: SocketAddr = SocketAddr::from(([10, 1, 2, 3], viewer_port));
    let peer = ViewerRendezvous::connect(&viewer, &target, &typed, vec![viewer_lan])
        .await
        .unwrap();
    assert_eq!(peer.host_reflexive, host_addr);
    assert_eq!(peer.host_local_addrs, vec![host_lan]);
    let relay = peer.relay.clone().expect("relay offered");
    assert_eq!(relay.addr, relay_addr);
    assert_eq!(relay.token(), Some([0x5a; 16]));

    let incoming = match next_event(&mut registration).await {
        RegistrationEvent::Incoming(incoming) => incoming,
        other => panic!("expected Incoming, got {other:?}"),
    };
    assert_eq!(
        incoming.viewer_reflexive,
        SocketAddr::from(([127, 0, 0, 1], viewer_port))
    );
    assert_eq!(incoming.viewer_local_addrs, vec![viewer_lan]);
    assert_eq!(incoming.relay, peer.relay);

    // Both sides punch, then the viewer opens the session on the same port.
    let punching_host = Arc::clone(&host);
    let targets = incoming.candidates();
    let punch = tokio::spawn(async move { punching_host.punch(&targets).await });
    viewer.punch(&[peer.host_reflexive]).await;
    let accepting_host = Arc::clone(&host);
    let accept = tokio::spawn(async move { accepting_host.accept().await.unwrap() });
    let session = tokio::time::timeout(
        WAIT,
        viewer.connect(
            peer.host_reflexive,
            "localhost",
            ClientTlsConfig::with_insecure_skip_verify().unwrap(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    let host_side = tokio::time::timeout(WAIT, accept).await.unwrap().unwrap();
    punch.await.unwrap();

    let alpn = session
        .handshake_data()
        .and_then(|d| d.downcast::<quinn::crypto::rustls::HandshakeData>().ok())
        .and_then(|d| d.protocol)
        .unwrap();
    assert_eq!(alpn, b"renderd-v1");
    assert_eq!(host_side.remote_address().port(), viewer_port);

    // The registration ends with its connection.
    drop(registration);
    tokio::time::timeout(WAIT, async {
        while rendezvous.host_count() != 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("registration was not dropped");
}

#[tokio::test]
async fn test_unknown_code_is_not_found_and_taken_code_is_refused() {
    let (rendezvous, target) = start_server(RendezvousLimits::default(), None);
    let code = HostCode::parse("AAAA-BBBB").unwrap();

    let viewer = QuicClient::bind_ephemeral().unwrap();
    let err = ViewerRendezvous::connect(&viewer, &target, &code, Vec::new())
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        RendezvousError::Refused {
            kind: ErrorKind::NotFound,
            ..
        }
    ));

    let first = start_host();
    let mut first_reg = HostRegistration::start(first, target.clone(), code, Vec::new());
    wait_registered(&mut first_reg).await;

    let second = start_host();
    let mut second_reg = HostRegistration::start(second, target.clone(), code, Vec::new());
    match next_event(&mut second_reg).await {
        RegistrationEvent::Refused { kind, .. } => assert_eq!(kind, ErrorKind::CodeTaken),
        other => panic!("expected CodeTaken, got {other:?}"),
    }
    assert_eq!(rendezvous.host_count(), 1);

    // Without a relay allocator no relay is offered.
    let peer = ViewerRendezvous::connect(&viewer, &target, &code, Vec::new())
        .await
        .unwrap();
    assert!(peer.relay.is_none());
}

#[tokio::test]
async fn test_requests_over_the_rate_limit_are_refused() {
    let limits = RendezvousLimits {
        request_rate: Rate {
            burst: 2,
            per_minute: 1,
        },
        ..RendezvousLimits::default()
    };
    let (_rendezvous, target) = start_server(limits, None);
    let code = HostCode::parse("CCCC-DDDD").unwrap();
    let viewer = QuicClient::bind_ephemeral().unwrap();

    for _ in 0..2 {
        let err = ViewerRendezvous::connect(&viewer, &target, &code, Vec::new())
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            RendezvousError::Refused {
                kind: ErrorKind::NotFound,
                ..
            }
        ));
    }
    let err = ViewerRendezvous::connect(&viewer, &target, &code, Vec::new())
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        RendezvousError::Refused {
            kind: ErrorKind::RateLimited,
            ..
        }
    ));
}

#[tokio::test]
async fn test_wrong_certificate_pin_fails() {
    let (_rendezvous, target) = start_server(RendezvousLimits::default(), None);
    let target = target.with_pin("00".repeat(32));
    let viewer = QuicClient::bind_ephemeral().unwrap();
    let code = HostCode::parse("EEEE-FFFF").unwrap();
    assert!(
        ViewerRendezvous::connect(&viewer, &target, &code, Vec::new())
            .await
            .is_err()
    );
}
