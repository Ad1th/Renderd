//! Control stream 0 message dispatch for the host daemon.

use renderd_config::{AbrConfig, HostConfig};
use renderd_crypto::auth::Binding;
use renderd_net::auth::{authenticate_viewer, connection_exporter};
use renderd_net::framing::{recv_control, send_control};
use renderd_proto::{
    envelope::ValidateHello,
    generated::renderd::{
        audio_format::Codec as AudioCodec, envelope::Payload, AudioFormat, DisplayInfo, Envelope,
        SessionConfig, SessionHello,
    },
    types::ViewerId,
    SessionFeatures,
};
use uuid::Uuid;

use crate::abr::AbrManager;
use crate::error::HostError;
use crate::scale::SizePolicy;
use crate::session::{auth::HostAuthenticator, HostSession};

/// Codecs this host's hardware encoder can produce, used to intersect with the
/// viewer's advertised preference list.
const HOST_SUPPORTED_CODECS: [&str; 2] = ["hevc", "h264"];

/// Sample rate of the host's audio stream, in Hz.
pub const AUDIO_SAMPLE_RATE: u32 = 48_000;

/// Channels of the host's audio stream (stereo).
pub const AUDIO_CHANNELS: u32 = 2;

/// The codecs this host can encode right now.
///
/// On Linux and Windows that depends on the GPU and driver (HEVC needs a
/// hardware encoder), so it is the subset an encoder actually opens for,
/// worked out once per process.
fn host_codecs() -> Vec<&'static str> {
    #[cfg(raw_capture)]
    {
        encodable(renderd_ffmpeg::encodable_codecs())
    }
    #[cfg(not(raw_capture))]
    {
        HOST_SUPPORTED_CODECS.to_vec()
    }
}

/// The entries of [`HOST_SUPPORTED_CODECS`] that are in `codecs`.
#[cfg(raw_capture)]
fn encodable(codecs: &[renderd_ffmpeg::Codec]) -> Vec<&'static str> {
    HOST_SUPPORTED_CODECS
        .into_iter()
        .filter(|name| codecs.iter().any(|codec| codec.name() == *name))
        .collect()
}

/// The first codec in `offered`, the viewer's list, that is in `supported`.
fn select_codec(offered: &[String], supported: &[&str]) -> Option<String> {
    offered
        .iter()
        .map(|c| c.to_ascii_lowercase())
        .find(|c| supported.contains(&c.as_str()))
}

/// Host control stream dispatcher.
#[derive(Debug, Default, Clone)]
pub struct ControlDispatcher;

impl ControlDispatcher {
    /// Creates a new [`ControlDispatcher`].
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Handles the Stream 0 session negotiation for a newly accepted QUIC connection.
    ///
    /// With `auth` set (`require_pairing = true`), the viewer must prove it is
    /// paired, or pair with the host's PIN, before it gets a `SessionConfig`
    /// and the session moves to `CONNECTED` (#139).
    ///
    /// `SessionConfig.input_enabled` is set when `host.remote_input` is on,
    /// the viewer authenticated, and the host may post input (on macOS, the
    /// Accessibility permission, asked for here). The caller starts the
    /// injector once it knows which display it captures.
    ///
    /// # Errors
    /// Returns [`HostError`] if stream acceptance, framing, or validation fails.
    ///
    /// # Panics
    /// Panics if internal payload validation invariants are violated.
    #[allow(clippy::cast_precision_loss, clippy::missing_panics_doc)]
    pub async fn handle_connection(
        &self,
        connection: &quinn::Connection,
        host_config: &HostConfig,
        abr_config: &AbrConfig,
        session: &HostSession,
        auth: Option<&HostAuthenticator>,
    ) -> Result<
        (
            SessionHello,
            SessionConfig,
            AbrManager,
            quinn::SendStream,
            quinn::RecvStream,
        ),
        HostError,
    > {
        let (mut send_stream, mut recv_stream) = connection.accept_bi().await.map_err(|e| {
            HostError::Initialization(format!(
                "Failed to accept bidirectional stream from viewer: {e}"
            ))
        })?;

        tracing::debug!(
            peer = %connection.remote_address(),
            "Stream 0 accepted from viewer"
        );

        let (hello, viewer_id) = read_hello(&mut recv_stream).await?;

        if let Some(auth) = auth {
            authenticate(
                connection,
                &mut send_stream,
                &mut recv_stream,
                auth,
                viewer_id,
            )
            .await?;
        }

        tracing::info!(
            viewer_id = %viewer_id,
            codecs = ?hello.supported_codecs,
            protocol_version = hello.protocol_version,
            "Received valid SessionHello from viewer"
        );

        // Honour the viewer's preference order rather than always forcing HEVC. The
        // viewer is the side with the hard constraint — a Windows box without the HEVC
        // Video Extensions can only decode H.264 — so it lists what it wants first and
        // the host takes the first entry it can actually encode.
        let selected_codec =
            select_codec(&hello.supported_codecs, &host_codecs()).ok_or_else(|| {
                HostError::Initialization(format!(
                    "Viewer offered no codec this host can encode: {:?}",
                    hello.supported_codecs
                ))
            })?;

        let display: &DisplayInfo = hello
            .display
            .as_ref()
            .expect("display validated non-None above");

        // Never capture faster than the viewer can show. A 60 Hz panel fed 120 fps
        // just drops every other frame after paying to encode and ship it.
        let frame_rate = negotiate_frame_rate(host_config.target_fps, display.refresh_rate);

        let ((stream_width, stream_height), abr) = negotiate_video(
            display,
            frame_rate,
            &selected_codec,
            host_config,
            abr_config,
            hello.max_decode_bitrate_kbps,
        );

        let features = decide_features(host_config, &hello, auth.is_some());

        let session_config = SessionConfig {
            selected_codec: selected_codec.clone(),
            width: stream_width,
            height: stream_height,
            frame_rate,
            initial_bitrate_kbps: abr.current_bitrate().0,
            codec_extra_data: vec![],
            phase_sync_enabled: host_config.vsync_phase_sync,
            input_enabled: decide_input(
                host_config.remote_input,
                auth.is_some(),
                crate::input::check_permission,
            ),
            clipboard_enabled: features.clipboard,
            files_enabled: features.files,
            audio_enabled: features.audio,
            audio_format: features.audio.then(session_audio_format),
        };

        let config_env = Envelope {
            payload: Some(Payload::Config(session_config.clone())),
        };
        send_control(&mut send_stream, &config_env)
            .await
            .map_err(|e| HostError::Initialization(format!("Failed to send SessionConfig: {e}")))?;

        session
            .complete_pairing(viewer_id, {
                // The socket is dual-stack, so an IPv4 viewer shows up as
                // ::ffff:a.b.c.d; name it the plain way.
                let addr = connection.remote_address();
                std::net::SocketAddr::new(addr.ip().to_canonical(), addr.port())
            })
            .map_err(|e| {
                HostError::Initialization(format!("Session transition to CONNECTED failed: {e}"))
            })?;

        tracing::info!(
            viewer_id = %viewer_id,
            codec = %selected_codec,
            width = session_config.width,
            height = session_config.height,
            fps = session_config.frame_rate,
            "SessionConfig sent — Stream 0 handshake complete, HostSession in CONNECTED state"
        );

        Ok((hello, session_config, abr, send_stream, recv_stream))
    }
}

/// Whether this session replays the viewer's input.
///
/// Only when `remote_input` is on, the viewer proved it is paired
/// (`authenticated`), and `permission` says the host may post input (on
/// macOS, the Accessibility permission). The permission is only asked for
/// when the rest allows input, so a host without remote input never shows
/// the Accessibility prompt.
fn decide_input(
    remote_input: bool,
    authenticated: bool,
    permission: impl FnOnce() -> Result<(), String>,
) -> bool {
    if !remote_input {
        return false;
    }
    if !authenticated {
        tracing::warn!("Remote input is on but the viewer is not authenticated; input is off");
        return false;
    }
    match permission() {
        Ok(()) => {
            tracing::info!("Remote input is on for this session");
            true
        }
        Err(e) => {
            tracing::warn!("Remote input is off for this session: {e}");
            false
        }
    }
}

/// Which of clipboard, files and audio this session turns on.
///
/// Each one is on only when the host config turns it on, the viewer asked
/// for it in its `SessionHello`, and the viewer proved it is paired
/// (`authenticated`). Pairing is forced on whenever any of them is on in the
/// config, so `authenticated` is false here only if that went wrong.
fn decide_features(
    host: &HostConfig,
    hello: &SessionHello,
    authenticated: bool,
) -> SessionFeatures {
    let asked = SessionFeatures::requested(hello);
    let allowed = SessionFeatures {
        clipboard: host.clipboard_sync,
        files: host.file_transfer,
        audio: host.audio,
    };
    let wanted = SessionFeatures {
        clipboard: asked.clipboard && allowed.clipboard,
        files: asked.files && allowed.files,
        audio: asked.audio && allowed.audio,
    };
    if wanted == SessionFeatures::default() {
        return wanted;
    }
    if !authenticated {
        tracing::warn!(
            "Clipboard, files and audio need PIN pairing; they are off for this session"
        );
        return SessionFeatures::default();
    }
    tracing::info!(
        clipboard = wanted.clipboard,
        files = wanted.files,
        audio = wanted.audio,
        "Optional features for this session"
    );
    wanted
}

/// The audio format the host streams in.
const fn session_audio_format() -> AudioFormat {
    AudioFormat {
        sample_rate: AUDIO_SAMPLE_RATE,
        channels: AUDIO_CHANNELS,
        codec: AudioCodec::PcmS16le as i32,
    }
}

/// Reads and validates the viewer's `SessionHello` from stream 0.
async fn read_hello(
    recv_stream: &mut quinn::RecvStream,
) -> Result<(SessionHello, ViewerId), HostError> {
    let hello_env = recv_control(recv_stream)
        .await
        .map_err(|e| HostError::Initialization(format!("Failed to read SessionHello: {e}")))?;

    let hello = match hello_env.payload {
        Some(Payload::Hello(h)) => h,
        other => {
            return Err(HostError::Initialization(format!(
                "Expected SessionHello on Stream 0, got {:?}",
                other.map(|p| std::mem::discriminant(&p))
            )));
        }
    };

    hello
        .validate(renderd_proto::PROTOCOL_VERSION)
        .map_err(|e| HostError::Initialization(format!("SessionHello validation failed: {e}")))?;

    let viewer_uuid = Uuid::parse_str(&hello.viewer_id).map_err(|e| {
        HostError::Initialization(format!(
            "Invalid viewer_id UUID '{:?}': {e}",
            hello.viewer_id
        ))
    })?;
    let viewer_id = ViewerId(viewer_uuid);
    Ok((hello, viewer_id))
}

/// Runs the #139 auth exchange for `viewer_id` on stream 0.
async fn authenticate(
    connection: &quinn::Connection,
    send_stream: &mut quinn::SendStream,
    recv_stream: &mut quinn::RecvStream,
    auth: &HostAuthenticator,
    viewer_id: ViewerId,
) -> Result<(), HostError> {
    let exporter = connection_exporter(connection)
        .map_err(|e| HostError::Initialization(format!("Viewer auth unavailable: {e}")))?;
    let binding = Binding {
        host_id: auth.host_id().0,
        viewer_id: viewer_id.0,
        exporter,
    };
    if let Err(e) = authenticate_viewer(recv_stream, send_stream, binding, auth).await {
        // Let the Error envelope reach the viewer before the connection is
        // dropped.
        let _ = send_stream.finish();
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), send_stream.stopped())
            .await;
        return Err(HostError::Initialization(format!(
            "Viewer {viewer_id} refused: {e}"
        )));
    }
    tracing::info!(viewer_id = %viewer_id, "Viewer authenticated");
    Ok(())
}

/// Negotiate capture and bitrate together. A fresh controller per handshake
/// also keeps a slow peer's last target out of the next session.
fn negotiate_video(
    display: &DisplayInfo,
    frame_rate: f32,
    codec: &str,
    host: &HostConfig,
    abr: &AbrConfig,
    decoder_limit: u32,
) -> ((u32, u32), AbrManager) {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fps = frame_rate.round().max(1.0) as u32;
    let policy = SizePolicy::for_motion(host.smooth_motion);
    let mut limits = abr.clone();
    if decoder_limit != 0 {
        limits.max_bitrate_kbps = limits.max_bitrate_kbps.min(decoder_limit);
        limits.min_bitrate_kbps = limits.min_bitrate_kbps.min(limits.max_bitrate_kbps);
    }
    let (_, ceiling) = limits.range_kbps();
    let size = policy.stream_size(
        display.width,
        display.height,
        fps,
        codec,
        ceiling,
        host.max_stream_height,
    );
    let start = policy.start_kbps(size, fps, codec, host.max_bitrate_kbps);
    let controller = AbrManager::from_config(&limits, start);
    let physical = (display.width, display.height);
    tracing::info!(
        ?physical, stream = ?size, ?policy,
        start_kbps = controller.current_bitrate().0, ceiling_kbps = ceiling,
        "Negotiated stream size and bitrate"
    );
    (size, controller)
}

/// Cap the host target at the viewer's refresh rate when known.
#[allow(clippy::cast_precision_loss)]
fn negotiate_frame_rate(host_target_fps: u32, viewer_refresh_hz: f32) -> f32 {
    let host = host_target_fps.max(1) as f32;
    if viewer_refresh_hz >= 20.0 && viewer_refresh_hz.is_finite() {
        host.min(viewer_refresh_hz.round())
    } else {
        host
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uhd() -> DisplayInfo {
        DisplayInfo {
            width: 3840,
            height: 2160,
            refresh_rate: 60.0,
            vrr_supported: false,
        }
    }

    #[test]
    fn sharp_keeps_native_4k_during_motion() {
        let host = HostConfig::default();
        let abr = AbrConfig::default();
        for codec in ["hevc", "h264"] {
            let (stream, controller) = negotiate_video(&uhd(), 60.0, codec, &host, &abr, 50_000);
            let start = controller.current_bitrate().0;
            let mut governor = crate::scale::ResolutionGovernor::new(
                stream,
                60,
                codec,
                SizePolicy::for_motion(host.smooth_motion),
            );
            assert_eq!(governor.start(start), (3840, 2160));
            assert!(crate::scale::fits(stream, 60, codec, start, 1.0));
            assert!(start <= 50_000);
        }
    }

    #[test]
    fn sharp_respects_rate_and_height_limits_independently() {
        let mut host = HostConfig::default();
        let abr = AbrConfig {
            max_bitrate_kbps: 10_000,
            ..AbrConfig::default()
        };
        let (size, controller) = negotiate_video(&uhd(), 60.0, "hevc", &host, &abr, 0);
        assert_eq!(size, (3840, 2160));
        assert_eq!(controller.current_bitrate().0, 10_000);
        host.max_stream_height = 1080;
        let (size, controller) = negotiate_video(&uhd(), 60.0, "hevc", &host, &abr, 6_000);
        assert_eq!(size, (1920, 1080));
        assert_eq!(controller.current_bitrate().0, 6_000);
    }

    #[test]
    fn smooth_still_sizes_from_the_ceiling() {
        let host = HostConfig {
            smooth_motion: true,
            ..HostConfig::default()
        };
        let abr = AbrConfig {
            max_bitrate_kbps: 6_000,
            ..AbrConfig::default()
        };
        let (size, controller) = negotiate_video(&uhd(), 60.0, "hevc", &host, &abr, 50_000);
        assert_eq!(size, (1600, 900));
        assert_eq!(controller.current_bitrate().0, 6_000);
    }

    #[test]
    fn test_input_needs_the_switch_pairing_and_permission() {
        let granted = || Ok(());
        let denied = || Err("no Accessibility".to_string());
        assert!(decide_input(true, true, granted));
        assert!(!decide_input(false, true, granted));
        assert!(!decide_input(true, false, granted));
        assert!(!decide_input(true, true, denied));
    }

    /// Every combination of host switch, viewer request and pairing: a
    /// feature is on only when all three say yes.
    #[test]
    fn test_features_need_host_viewer_and_pairing() {
        for bits in 0..8_u8 {
            let (host_on, asked, authenticated) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
            let host = HostConfig {
                clipboard_sync: host_on,
                file_transfer: host_on,
                audio: host_on,
                ..HostConfig::default()
            };
            let hello = SessionHello {
                wants_clipboard: asked,
                wants_files: asked,
                wants_audio: asked,
                ..make_hello()
            };
            let on = host_on && asked && authenticated;
            assert_eq!(
                decide_features(&host, &hello, authenticated),
                SessionFeatures {
                    clipboard: on,
                    files: on,
                    audio: on
                },
                "host {host_on} asked {asked} authenticated {authenticated}"
            );
        }
    }

    /// Each feature follows only its own switch and its own request.
    #[test]
    fn test_features_are_independent() {
        let host = HostConfig {
            clipboard_sync: true,
            audio: true,
            ..HostConfig::default()
        };
        let hello = SessionHello {
            wants_clipboard: true,
            wants_files: true,
            ..make_hello()
        };
        assert_eq!(
            decide_features(&host, &hello, true),
            SessionFeatures {
                clipboard: true,
                files: false,
                audio: false
            }
        );
    }

    #[test]
    fn test_audio_format_is_48k_stereo_pcm() {
        let format = session_audio_format();
        assert_eq!(format.sample_rate, 48_000);
        assert_eq!(format.channels, 2);
        assert_eq!(format.codec(), AudioCodec::PcmS16le);
    }

    #[test]
    fn test_input_permission_is_not_asked_when_input_is_off() {
        let asked = std::cell::Cell::new(false);
        let ask = || {
            asked.set(true);
            Ok(())
        };
        assert!(!decide_input(false, true, ask));
        assert!(!decide_input(true, false, ask));
        assert!(!asked.get());
    }

    #[test]
    fn test_frame_rate_capped_by_viewer_refresh() {
        assert!((negotiate_frame_rate(120, 60.0) - 60.0).abs() < f32::EPSILON);
        assert!((negotiate_frame_rate(60, 144.0) - 60.0).abs() < f32::EPSILON);
        assert!((negotiate_frame_rate(60, 0.0) - 60.0).abs() < f32::EPSILON);
        assert!((negotiate_frame_rate(60, 59.94) - 60.0).abs() < f32::EPSILON);
    }
    use renderd_proto::{
        envelope::ValidateConfig,
        generated::renderd::{DisplayInfo, SessionHello},
    };
    use uuid::Uuid;

    fn make_hello() -> SessionHello {
        SessionHello {
            protocol_version: renderd_proto::PROTOCOL_VERSION,
            min_required_version: 1,
            viewer_id: Uuid::new_v4().to_string(),
            supported_codecs: vec!["hevc".to_string(), "h264".to_string()],
            max_decode_bitrate_kbps: 50_000,
            display: Some(DisplayInfo {
                width: 1920,
                height: 1080,
                refresh_rate: 60.0,
                vrr_supported: false,
            }),
            hw_decode_available: true,
            session_nonce: "test-nonce-abc123".to_string(),
            ..SessionHello::default()
        }
    }

    #[tokio::test]
    async fn native_handshake_and_video_pressure_on_a_shared_quic_connection() {
        use crate::encode::EncodePipeline;
        use bytes::Bytes;
        use renderd_net::{
            ClientTlsConfig, FragmentBurst, QuicClient, QuicServer, ServerTlsConfig,
        };
        use renderd_proto::ReactiveStats;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer};
        use std::time::Duration;

        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let der = CertificateDer::from(cert.cert.der().to_vec());
        let key = PrivateKeyDer::Pkcs8(cert.key_pair.serialize_der().into());
        let tls = ServerTlsConfig::from_cert(vec![der.clone()], key, None).unwrap();
        let server = QuicServer::bind("127.0.0.1:0".parse().unwrap(), tls).unwrap();
        let client = QuicClient::bind_ephemeral().unwrap();
        let tls = ClientTlsConfig::with_pinned_cert(None, der).unwrap();
        let (host, viewer) = tokio::join!(
            server.accept(),
            client.connect(server.local_addr().unwrap(), "localhost", tls),
        );
        let (host, viewer) = (host.unwrap(), viewer.unwrap());
        let (mut tx, mut rx) = viewer.open_bi().await.unwrap();
        let hello = SessionHello {
            display: Some(uhd()),
            ..make_hello()
        };
        let request = Envelope {
            payload: Some(Payload::Hello(hello)),
        };
        send_control(&mut tx, &request).await.unwrap();
        let (_, cfg, abr, _send, _recv) = ControlDispatcher::new()
            .handle_connection(
                &host,
                &HostConfig::default(),
                &AbrConfig::default(),
                &HostSession::new(),
                None,
            )
            .await
            .unwrap();
        let Some(Payload::Config(received)) = recv_control(&mut rx).await.unwrap().payload else {
            panic!("expected the negotiated SessionConfig");
        };
        received.validate().unwrap();
        assert_eq!(received, cfg);
        assert_eq!((cfg.width, cfg.height), (3840, 2160));
        assert_eq!(cfg.initial_bitrate_kbps, abr.current_bitrate().0);

        // No await during the burst, so the current-thread runtime cannot
        // packetize these datagrams before we sample the queue.
        let pipeline = EncodePipeline::new();
        pipeline.set_bitrate(cfg.initial_bitrate_kbps).unwrap();
        let link = pipeline.link();
        for seq in 0..400 {
            let pcm = renderd_frame::encode_audio_datagram(
                renderd_frame::AudioPacketHeader { seq, capture_us: 0 },
                &[0; 960],
            )
            .unwrap();
            host.send_datagram(Bytes::from(pcm)).unwrap();
        }
        assert!(FragmentBurst::queued_bytes(&host) > 380_000);
        assert!(!link.should_skip_frame(cfg.initial_bitrate_kbps));
        let decision = abr
            .on_reactive_stats(&ReactiveStats::default(), &pipeline)
            .unwrap();
        assert_eq!(decision.target_bitrate_kbps.0, cfg.initial_bitrate_kbps);

        let fragment = Bytes::from(vec![7; 1000]);
        for _ in 0..400 {
            host.send_datagram(link.track_video(fragment.clone()))
                .unwrap();
        }
        assert_eq!(link.queued_bytes(), 400_000);
        assert!(link.should_skip_frame(cfg.initial_bitrate_kbps));
        let decision = abr
            .on_reactive_stats(&ReactiveStats::default(), &pipeline)
            .unwrap();
        assert!(decision.target_bitrate_kbps.0 < cfg.initial_bitrate_kbps);
        tokio::time::timeout(Duration::from_secs(5), async {
            while link.queued_bytes() > 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert!(!link.should_skip_frame(pipeline.current_bitrate()));
    }

    fn negotiate(offered: &[&str]) -> Option<String> {
        let offered: Vec<String> = offered.iter().map(ToString::to_string).collect();
        select_codec(&offered, &HOST_SUPPORTED_CODECS)
    }

    /// A Linux host without a hardware HEVC encoder takes H.264 even from a
    /// viewer that prefers HEVC, rather than accepting a stream it cannot
    /// produce.
    #[cfg(target_os = "linux")]
    #[test]
    fn test_linux_negotiates_only_what_it_can_encode() {
        use renderd_ffmpeg::Codec;
        assert_eq!(encodable(&[Codec::H264]), ["h264"]);
        assert_eq!(encodable(&[Codec::H264, Codec::Hevc]), ["hevc", "h264"]);
        assert_eq!(encodable(&[]), [] as [&str; 0]);
        let offered = ["hevc".to_string(), "h264".to_string()];
        assert_eq!(
            select_codec(&offered, &encodable(&[Codec::H264])).as_deref(),
            Some("h264")
        );
        assert_eq!(
            select_codec(&offered[..1], &encodable(&[Codec::H264])),
            None
        );
    }

    /// The viewer's order decides, so a viewer that can only really decode H.264 is not
    /// handed an HEVC stream it will never display.
    #[test]
    fn test_codec_negotiation_follows_viewer_preference() {
        assert_eq!(negotiate(&["h264", "hevc"]).as_deref(), Some("h264"));
        assert_eq!(negotiate(&["hevc", "h264"]).as_deref(), Some("hevc"));
    }

    #[test]
    fn test_codec_negotiation_skips_unknown_and_is_case_insensitive() {
        assert_eq!(negotiate(&["vp9", "av1", "HEVC"]).as_deref(), Some("hevc"));
        assert_eq!(negotiate(&["vp9"]), None);
        assert_eq!(negotiate(&[]), None);
    }
}
