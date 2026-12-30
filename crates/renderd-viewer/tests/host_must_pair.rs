//! A host that skips pairing gets no more than a picture on this screen: it
//! cannot turn on control, clipboard, files or audio. A real host pairs first
//! when any of them is on, so one that does not is not the host the user meant.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use renderd_net::auth::{
    authenticate_viewer, connection_exporter, HostAuthBackend, PinRefusal, ViewerAuthBackend,
};
use renderd_net::framing::{recv_control, send_control};
use renderd_net::{ClientTlsConfig, QuicClient, QuicServer, ServerTlsConfig};
use renderd_proto::generated::renderd::{
    envelope::Payload, AuthChallenge, DisplayInfo, Envelope, SessionConfig,
};
use renderd_proto::SessionFeatures;
use renderd_viewer::network::control::ViewerControlClient;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(15);
const HOST: Uuid = Uuid::from_u128(0x11);
const PIN: &str = "409173";

/// Credentials for either side, in memory.
#[derive(Default)]
struct Store(Mutex<HashMap<Uuid, Vec<u8>>>);

impl HostAuthBackend for Store {
    fn pair_token(&self, viewer_id: Uuid) -> Result<Option<Vec<u8>>, String> {
        Ok(self.0.lock().unwrap().get(&viewer_id).cloned())
    }
    fn show_pin(&self) -> Result<(), String> {
        Ok(())
    }
    fn begin_attempt(&self) -> Result<String, PinRefusal> {
        Ok(PIN.to_string())
    }
    fn finish_attempt(&self, viewer_id: Uuid, pair_token: Vec<u8>) -> Result<(), String> {
        self.0.lock().unwrap().insert(viewer_id, pair_token);
        Ok(())
    }
}

impl ViewerAuthBackend for Store {
    fn pair_token(&self, host_id: Uuid) -> Option<Vec<u8>> {
        self.0.lock().unwrap().get(&host_id).cloned()
    }
    fn pin(&self) -> Option<String> {
        Some(PIN.to_string())
    }
    fn save_pair_token(&self, host_id: Uuid, pair_token: Vec<u8>) -> Result<(), String> {
        self.0.lock().unwrap().insert(host_id, pair_token);
        Ok(())
    }
}

fn picture_only() -> SessionConfig {
    SessionConfig {
        selected_codec: "h264".to_string(),
        width: 1920,
        height: 1080,
        frame_rate: 60.0,
        initial_bitrate_kbps: 10_000,
        ..SessionConfig::default()
    }
}

/// Everything a host can turn on.
fn everything() -> SessionConfig {
    SessionConfig {
        input_enabled: true,
        clipboard_enabled: true,
        files_enabled: true,
        audio_enabled: true,
        ..picture_only()
    }
}

/// What a host does between `SessionHello` and `SessionConfig`.
#[derive(Clone, Copy, Debug)]
enum Host {
    /// Pairs, or checks the saved pairing, like a real one.
    Pairs,
    /// Says nothing about pairing.
    Skips,
    /// Asks the viewer to pair, or for the saved pairing, and goes on without
    /// proving anything itself.
    StopsHalfway,
}

/// One viewer and one host, with what they remember of each other.
#[derive(Default)]
struct Desk {
    viewer: Arc<Store>,
    host: Arc<Store>,
}

impl Desk {
    /// Connects once. The viewer asks for `wants`, the host does what `kind`
    /// says and then sends `config`. Returns what the viewer made of it.
    async fn connect(
        &self,
        kind: Host,
        wants: SessionFeatures,
        config: SessionConfig,
    ) -> Result<SessionConfig, String> {
        let cert = rcgen::generate_simple_self_signed(vec!["renderd-host".to_string()]).unwrap();
        let key = PrivateKeyDer::Pkcs8(cert.key_pair.serialize_der().into());
        let tls = ServerTlsConfig::from_cert(
            vec![CertificateDer::from(cert.cert.der().to_vec())],
            key,
            None,
        )
        .unwrap();
        let server = QuicServer::bind("127.0.0.1:0".parse().unwrap(), tls).unwrap();
        let addr = server.local_addr().unwrap();

        let store = self.host.clone();
        let host = tokio::spawn(async move {
            let conn = server.accept().await.unwrap();
            let (mut send, mut recv) = conn.accept_bi().await.unwrap();
            let Some(Payload::Hello(hello)) = recv_control(&mut recv).await.unwrap().payload else {
                panic!("the viewer did not say hello first");
            };
            let viewer_id = hello.viewer_id.parse().unwrap();
            match kind {
                Host::Pairs => {
                    let binding = renderd_crypto::auth::Binding {
                        host_id: HOST,
                        viewer_id,
                        exporter: connection_exporter(&conn).unwrap(),
                    };
                    authenticate_viewer(&mut recv, &mut send, binding, &*store)
                        .await
                        .unwrap();
                }
                Host::Skips => {}
                Host::StopsHalfway => {
                    let known = HostAuthBackend::pair_token(&*store, viewer_id).unwrap();
                    let challenge = Envelope {
                        payload: Some(Payload::AuthChallenge(AuthChallenge {
                            host_id: HOST.to_string(),
                            pin_required: known.is_none(),
                        })),
                    };
                    send_control(&mut send, &challenge).await.unwrap();
                    recv_control(&mut recv).await.unwrap();
                }
            }
            let envelope = Envelope {
                payload: Some(Payload::Config(config)),
            };
            send_control(&mut send, &envelope).await.unwrap();
            // Stay up until the viewer is done with the connection.
            conn.closed().await;
        });

        let client = QuicClient::bind_ephemeral().unwrap();
        let conn = client
            .connect(
                addr,
                "renderd-host",
                ClientTlsConfig::with_insecure_skip_verify().unwrap(),
            )
            .await
            .unwrap();
        let display = DisplayInfo {
            width: 1920,
            height: 1080,
            refresh_rate: 60.0,
            vrr_supported: false,
        };
        let viewer = ViewerControlClient::new(Uuid::from_u128(0x22))
            .with_auth(self.viewer.clone() as Arc<dyn ViewerAuthBackend>)
            .with_features(wants);
        let result = tokio::time::timeout(
            WAIT,
            viewer.negotiate(&conn, display, vec!["h264".to_string()], 50_000, true),
        )
        .await
        .expect("the handshake finished in time");
        let result = result
            .map(|(_, config, _, _)| config)
            .map_err(|e| e.to_string());
        conn.close(0u32.into(), b"done");
        tokio::time::timeout(WAIT, host).await.unwrap().unwrap();
        result
    }
}

/// A viewer that asked for nothing, and one that asked for all it can.
const WANTS: [SessionFeatures; 2] = [
    SessionFeatures {
        clipboard: false,
        files: false,
        audio: false,
    },
    SessionFeatures {
        clipboard: true,
        files: true,
        audio: true,
    },
];

#[tokio::test]
async fn test_a_host_that_skips_pairing_cannot_turn_on_control_or_sharing() {
    let mut turned_on = [
        picture_only(),
        picture_only(),
        picture_only(),
        picture_only(),
    ];
    turned_on[0].input_enabled = true;
    turned_on[1].clipboard_enabled = true;
    turned_on[2].files_enabled = true;
    turned_on[3].audio_enabled = true;
    for wants in WANTS {
        for config in &turned_on {
            let result = Desk::default()
                .connect(Host::Skips, wants, config.clone())
                .await;
            assert!(
                result
                    .as_ref()
                    .is_err_and(|e| e.contains("without pairing")),
                "{config:?} from a host that did not pair: {result:?}"
            );
        }
    }
}

#[tokio::test]
async fn test_a_host_that_skips_pairing_can_still_show_a_picture() {
    // Hosts before 1.4, and hosts with `require_pairing = false`.
    let config = Desk::default()
        .connect(Host::Skips, WANTS[1], picture_only())
        .await
        .unwrap();
    assert_eq!((config.width, config.height), (1920, 1080));
}

#[tokio::test]
async fn test_a_paired_host_can_turn_on_control_and_sharing() {
    let desk = Desk::default();
    // The first connection types the PIN, the second uses the saved pairing.
    for _ in 0..2 {
        let config = desk.connect(Host::Pairs, WANTS[1], everything()).await;
        assert_eq!(config.unwrap(), everything());
    }
}

#[tokio::test]
async fn test_a_host_that_stops_pairing_halfway_gets_nothing() {
    let desk = Desk::default();
    let result = desk
        .connect(Host::StopsHalfway, WANTS[1], everything())
        .await;
    assert!(result.is_err(), "{result:?}");
    assert!(
        ViewerAuthBackend::pair_token(&*desk.viewer, HOST).is_none(),
        "the viewer saved a pairing that was never finished"
    );
}

#[tokio::test]
async fn test_a_saved_pairing_does_not_excuse_a_host_that_skips_the_check() {
    let desk = Desk::default();
    desk.connect(Host::Pairs, WANTS[1], everything())
        .await
        .unwrap();
    for kind in [Host::Skips, Host::StopsHalfway] {
        let result = desk.connect(kind, WANTS[1], everything()).await;
        assert!(result.is_err(), "{kind:?}: {result:?}");
    }
}
