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
use renderd_proto::generated::renderd::{envelope::Payload, DisplayInfo, Envelope, SessionConfig};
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

/// Connects a viewer to a host that answers `SessionHello` with `config`,
/// after pairing if `pairs` says so. Returns what the viewer made of it.
async fn connect(config: SessionConfig, pairs: bool) -> Result<SessionConfig, String> {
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

    let host = tokio::spawn(async move {
        let conn = server.accept().await.unwrap();
        let (mut send, mut recv) = conn.accept_bi().await.unwrap();
        let Some(Payload::Hello(hello)) = recv_control(&mut recv).await.unwrap().payload else {
            panic!("the viewer did not say hello first");
        };
        if pairs {
            let binding = renderd_crypto::auth::Binding {
                host_id: HOST,
                viewer_id: hello.viewer_id.parse().unwrap(),
                exporter: connection_exporter(&conn).unwrap(),
            };
            authenticate_viewer(&mut recv, &mut send, binding, &Store::default())
                .await
                .unwrap();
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
        .with_auth(Arc::new(Store::default()) as Arc<dyn ViewerAuthBackend>);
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

#[tokio::test]
async fn test_a_host_that_skips_pairing_cannot_turn_on_control_or_sharing() {
    let turned_on = [
        (
            "control",
            SessionConfig {
                input_enabled: true,
                ..picture_only()
            },
        ),
        (
            "clipboard",
            SessionConfig {
                clipboard_enabled: true,
                ..picture_only()
            },
        ),
        (
            "files",
            SessionConfig {
                files_enabled: true,
                ..picture_only()
            },
        ),
        (
            "audio",
            SessionConfig {
                audio_enabled: true,
                ..picture_only()
            },
        ),
    ];
    for (what, config) in turned_on {
        let result = connect(config, false).await;
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.contains("without pairing")),
            "{what} from a host that did not pair: {result:?}"
        );
    }
}

#[tokio::test]
async fn test_a_host_that_skips_pairing_can_still_show_a_picture() {
    // Hosts before 1.4, and hosts with `require_pairing = false`.
    let config = connect(picture_only(), false).await.unwrap();
    assert_eq!((config.width, config.height), (1920, 1080));
}

#[tokio::test]
async fn test_a_paired_host_can_turn_on_control_and_sharing() {
    let config = SessionConfig {
        input_enabled: true,
        clipboard_enabled: true,
        files_enabled: true,
        audio_enabled: true,
        ..picture_only()
    };
    assert_eq!(connect(config.clone(), true).await.unwrap(), config);
}
