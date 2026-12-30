//! Viewer control stream client for Stream 0 session negotiation.

use std::sync::Arc;

use renderd_net::auth::{answer_challenge, connection_exporter, ViewerAuthBackend};
use renderd_net::framing::{recv_control, send_control};
use renderd_proto::{
    envelope::{ValidateConfig, ValidateHello},
    generated::renderd::{envelope::Payload, DisplayInfo, Envelope, SessionConfig, SessionHello},
    SessionFeatures, PROTOCOL_VERSION,
};
use uuid::Uuid;

use crate::error::ViewerError;

/// Viewer-side Stream 0 session handshake client.
pub struct ViewerControlClient {
    viewer_id: Uuid,
    auth: Option<Arc<dyn ViewerAuthBackend>>,
    wants: SessionFeatures,
}

impl std::fmt::Debug for ViewerControlClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViewerControlClient")
            .field("viewer_id", &self.viewer_id)
            .field("wants", &self.wants)
            .finish_non_exhaustive()
    }
}

impl ViewerControlClient {
    /// Creates a new [`ViewerControlClient`] with the given viewer UUID.
    #[must_use]
    pub const fn new(viewer_id: Uuid) -> Self {
        Self {
            viewer_id,
            auth: None,
            wants: SessionFeatures {
                clipboard: false,
                files: false,
                audio: false,
            },
        }
    }

    /// Asks the host for clipboard sync, file transfer and audio as `wants`
    /// says (`SessionHello.wants_*`). The host turns each on only if it
    /// allows it too and this viewer is paired.
    #[must_use]
    pub const fn with_features(mut self, wants: SessionFeatures) -> Self {
        self.wants = wants;
        self
    }

    /// The `SessionHello` this client sends.
    fn hello(
        &self,
        display: DisplayInfo,
        supported_codecs: Vec<String>,
        max_decode_bitrate_kbps: u32,
        hw_decode_available: bool,
    ) -> SessionHello {
        SessionHello {
            protocol_version: PROTOCOL_VERSION,
            min_required_version: 1,
            viewer_id: self.viewer_id.to_string(),
            supported_codecs,
            max_decode_bitrate_kbps,
            display: Some(display),
            hw_decode_available,
            session_nonce: Uuid::new_v4().to_string(),
            wants_clipboard: self.wants.clipboard,
            wants_files: self.wants.files,
            wants_audio: self.wants.audio,
        }
    }

    /// Answers a host that requires authentication (#139) with these
    /// credentials. Without them such a host refuses the viewer.
    #[must_use]
    pub fn with_auth(mut self, auth: Arc<dyn ViewerAuthBackend>) -> Self {
        self.auth = Some(auth);
        self
    }

    /// Opens Stream 0, sends [`SessionHello`], and reads the host's [`SessionConfig`].
    ///
    /// # Errors
    /// Returns [`ViewerError`] if stream opening, framing, or validation fails.
    pub async fn negotiate(
        &self,
        connection: &quinn::Connection,
        display: DisplayInfo,
        supported_codecs: Vec<String>,
        max_decode_bitrate_kbps: u32,
        hw_decode_available: bool,
    ) -> Result<
        (
            SessionHello,
            SessionConfig,
            quinn::SendStream,
            quinn::RecvStream,
        ),
        ViewerError,
    > {
        let (mut send_stream, mut recv_stream) = connection
            .open_bi()
            .await
            .map_err(|e| ViewerError::Network(format!("Failed to open Stream 0 to host: {e}")))?;

        let hello = self.hello(
            display,
            supported_codecs.clone(),
            max_decode_bitrate_kbps,
            hw_decode_available,
        );

        hello
            .validate(PROTOCOL_VERSION)
            .map_err(|e| ViewerError::Network(format!("SessionHello is invalid: {e}")))?;

        let hello_env = Envelope {
            payload: Some(Payload::Hello(hello.clone())),
        };
        send_control(&mut send_stream, &hello_env)
            .await
            .map_err(|e| ViewerError::Network(format!("Failed to send SessionHello: {e}")))?;

        tracing::info!(
            viewer_id = %self.viewer_id,
            codecs = ?supported_codecs,
            "SessionHello sent to host — awaiting SessionConfig"
        );

        let mut config_env = recv_control(&mut recv_stream)
            .await
            .map_err(|e| ViewerError::Network(format!("Failed to read SessionConfig: {e}")))?;

        let mut paired = false;
        if let Some(Payload::AuthChallenge(challenge)) = &config_env.payload {
            let Some(auth) = &self.auth else {
                return Err(ViewerError::Network(
                    "Host requires pairing but this viewer has no credential store".to_string(),
                ));
            };
            let exporter = connection_exporter(connection)
                .map_err(|e| ViewerError::Network(format!("Cannot authenticate: {e}")))?;
            answer_challenge(
                &mut recv_stream,
                &mut send_stream,
                challenge,
                self.viewer_id,
                exporter,
                auth.as_ref(),
            )
            .await
            .map_err(|e| ViewerError::Network(e.to_string()))?;
            paired = true;
            config_env = recv_control(&mut recv_stream)
                .await
                .map_err(|e| ViewerError::Network(format!("Failed to read SessionConfig: {e}")))?;
        }

        let config = match config_env.payload {
            Some(Payload::Config(c)) => c,
            Some(Payload::Error(err)) => {
                return Err(ViewerError::Network(format!(
                    "Host rejected session: code={} msg={}",
                    err.code, err.message
                )));
            }
            other => {
                return Err(ViewerError::Network(format!(
                    "Expected SessionConfig, got unexpected variant: {:?}",
                    other.map(|p| std::mem::discriminant(&p))
                )));
            }
        };

        config
            .validate()
            .map_err(|e| ViewerError::Network(format!("Received invalid SessionConfig: {e}")))?;

        // A real host pairs before it turns any of these on. One that skips
        // that is not the host the user meant, and would get what they type.
        if !paired && shares_more_than_picture(&config) {
            return Err(ViewerError::Network(
                "the host turned on control, clipboard, files or audio without pairing; \
                 the connection may be intercepted"
                    .to_string(),
            ));
        }

        tracing::info!(
            codec = %config.selected_codec,
            width = config.width,
            height = config.height,
            fps = config.frame_rate,
            bitrate_kbps = config.initial_bitrate_kbps,
            "SessionConfig received and validated — Stream 0 handshake complete"
        );

        Ok((hello, config, send_stream, recv_stream))
    }
}

/// Whether the host turned on anything besides showing its screen.
const fn shares_more_than_picture(config: &SessionConfig) -> bool {
    config.input_enabled || config.clipboard_enabled || config.files_enabled || config.audio_enabled
}

/// What the host control reader dropped, for logs and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostControlDrops {
    /// `ClipboardUpdate`s dropped because clipboard sync is off.
    pub clipboard: u64,
    /// `FileResult`s dropped because file transfer is off.
    pub file_results: u64,
}

/// Reads what the host sends on Stream 0 after `SessionConfig`, until the
/// stream ends.
///
/// `ClipboardUpdate` and `FileResult` are dropped when `features` has their
/// feature off (logged once each at debug). Other messages are ignored.
/// With clipboard sync on, each `ClipboardUpdate` goes to `clipboard`, which
/// stops when this reader ends with the session.
pub async fn run_host_control_reader<R>(
    mut recv_stream: R,
    features: SessionFeatures,
    clipboard: Option<renderd_clipboard::ClipboardSync>,
) -> HostControlDrops
where
    R: tokio::io::AsyncReadExt + Unpin,
{
    let mut drops = HostControlDrops::default();
    while let Ok(envelope) = recv_control(&mut recv_stream).await {
        match envelope.payload {
            Some(Payload::Clipboard(update)) => {
                if features.clipboard {
                    // Handed to the clipboard thread; this never waits.
                    if let Some(clipboard) = &clipboard {
                        clipboard.apply(update);
                    }
                } else {
                    if drops.clipboard == 0 {
                        tracing::debug!(
                            "Host sent a clipboard update but clipboard sync is off for this session; dropping it"
                        );
                    }
                    drops.clipboard += 1;
                }
            }
            Some(Payload::FileResult(result)) => {
                if features.files {
                    renderd_net::file_session::log_file_result(&result);
                } else {
                    if drops.file_results == 0 {
                        tracing::debug!(
                            "Host sent a file result but file transfer is off for this session; dropping it"
                        );
                    }
                    drops.file_results += 1;
                }
            }
            other => {
                tracing::trace!(
                    kind = ?other.map(|p| std::mem::discriminant(&p)),
                    "Ignoring host control message"
                );
            }
        }
    }
    drops
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display() -> DisplayInfo {
        DisplayInfo {
            width: 1920,
            height: 1080,
            refresh_rate: 60.0,
            vrr_supported: false,
        }
    }

    fn clipboard() -> Envelope {
        Envelope {
            payload: Some(Payload::Clipboard(
                renderd_proto::generated::renderd::ClipboardUpdate {
                    seq: 1,
                    content: Some(
                        renderd_proto::generated::renderd::clipboard_update::Content::Text(
                            "hi".to_string(),
                        ),
                    ),
                },
            )),
        }
    }

    fn file_result() -> Envelope {
        Envelope {
            payload: Some(Payload::FileResult(
                renderd_proto::generated::renderd::FileResult {
                    transfer_id: 3,
                    ok: true,
                    error: String::new(),
                },
            )),
        }
    }

    #[tokio::test]
    async fn test_a_later_config_turns_nothing_on() {
        let (mut host, viewer) = tokio::io::duplex(4096);
        let config = Envelope {
            payload: Some(Payload::Config(SessionConfig {
                selected_codec: "h264".to_string(),
                width: 1920,
                height: 1080,
                frame_rate: 60.0,
                initial_bitrate_kbps: 10_000,
                input_enabled: true,
                clipboard_enabled: true,
                files_enabled: true,
                audio_enabled: true,
                ..SessionConfig::default()
            })),
        };
        for env in [config, clipboard(), file_result()] {
            send_control(&mut host, &env).await.unwrap();
        }
        drop(host);
        let drops = run_host_control_reader(viewer, SessionFeatures::default(), None).await;
        assert_eq!(
            drops,
            HostControlDrops {
                clipboard: 1,
                file_results: 1
            }
        );
    }

    #[tokio::test]
    async fn test_reader_drops_feature_messages_when_off() {
        let (mut host, viewer) = tokio::io::duplex(4096);
        for env in [clipboard(), file_result(), clipboard()] {
            send_control(&mut host, &env).await.unwrap();
        }
        drop(host);
        let drops = run_host_control_reader(viewer, SessionFeatures::default(), None).await;
        assert_eq!(
            drops,
            HostControlDrops {
                clipboard: 2,
                file_results: 1
            }
        );
    }

    #[tokio::test]
    async fn test_reader_passes_feature_messages_when_on() {
        let (mut host, viewer) = tokio::io::duplex(4096);
        send_control(&mut host, &clipboard()).await.unwrap();
        send_control(&mut host, &file_result()).await.unwrap();
        drop(host);
        let on = SessionFeatures {
            clipboard: true,
            files: true,
            audio: false,
        };
        assert_eq!(
            run_host_control_reader(viewer, on, None).await,
            HostControlDrops::default()
        );
    }

    /// An in-memory clipboard shared with the test.
    struct FakeClipboard(std::sync::Arc<std::sync::Mutex<Option<renderd_clipboard::ClipContent>>>);

    impl renderd_clipboard::ClipboardBackend for FakeClipboard {
        fn read(&mut self, _include_image: bool) -> Option<renderd_clipboard::ClipContent> {
            self.0.lock().unwrap().clone()
        }
        fn write(&mut self, content: &renderd_clipboard::ClipContent) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(content.clone());
            Ok(())
        }
    }

    #[tokio::test]
    async fn test_reader_applies_clipboard_and_stops_sync_at_session_end() {
        use std::time::Duration;
        let wait = Duration::from_secs(5);
        let held = std::sync::Arc::new(std::sync::Mutex::new(None));
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let for_thread = std::sync::Arc::clone(&held);
        let sync = renderd_clipboard::ClipboardSync::start_with(
            renderd_clipboard::MAX_WIRE_BYTES,
            tx,
            Duration::from_millis(5),
            move || Ok(FakeClipboard(for_thread)),
        )
        .unwrap();

        let (mut host, viewer) = tokio::io::duplex(4096);
        send_control(&mut host, &clipboard()).await.unwrap();
        let on = SessionFeatures {
            clipboard: true,
            ..SessionFeatures::default()
        };
        let reader = tokio::spawn(run_host_control_reader(viewer, on, Some(sync)));
        tokio::time::timeout(wait, async {
            while *held.lock().unwrap()
                != Some(renderd_clipboard::ClipContent::Text("hi".to_string()))
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();

        // The session ends: the reader returns, the sync stops, and it lets
        // go of the Stream 0 queue without echoing the host's text.
        drop(host);
        assert_eq!(reader.await.unwrap(), HostControlDrops::default());
        assert!(tokio::time::timeout(wait, rx.recv())
            .await
            .unwrap()
            .is_none());
    }

    #[test]
    fn test_hello_asks_for_nothing_by_default() {
        let hello = ViewerControlClient::new(Uuid::new_v4()).hello(
            display(),
            vec!["h264".to_string()],
            50_000,
            true,
        );
        assert!(hello.validate(PROTOCOL_VERSION).is_ok());
        assert_eq!(
            SessionFeatures::requested(&hello),
            SessionFeatures::default()
        );
    }

    #[test]
    fn test_hello_carries_the_requested_features() {
        let wants = SessionFeatures {
            clipboard: true,
            files: false,
            audio: true,
        };
        let hello = ViewerControlClient::new(Uuid::new_v4())
            .with_features(wants)
            .hello(display(), vec!["h264".to_string()], 50_000, true);
        assert_eq!(SessionFeatures::requested(&hello), wants);
    }
}
