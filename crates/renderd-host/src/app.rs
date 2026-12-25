//! Host application state machine and run loop.
//!
//! `HostApp` initializes and orchestrates all host subsystems:
//! - Screen capture pipeline (`CapturePipeline`)
//! - Hardware video encoder (`EncodePipeline`)
//! - Presentation clock controller (`ClockController`)
//! - Adaptive bitrate controller (`AbrManager`)
//! - Session lifecycle manager (`HostSession`)
//! - Network manager (`NetworkManager`)
//! - UI manager (`UiManager`)
//! - QUIC server listener (`QuicServer`)
//! - mDNS Bonjour advertiser (`BonjourAdvertiser`)
//!
//! The run loop blocks until the process receives SIGINT or SIGTERM.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};

use rcgen::generate_simple_self_signed;
use renderd_config::RenderdConfig;
use renderd_discovery::{Advertiser, ServiceRecord};
use renderd_net::{QuicServer, ServerTlsConfig};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use uuid::Uuid;

use crate::capture::{CapturePipeline, CaptureTarget};
use crate::cli::CaptureSource;
use crate::clock::ClockController;
#[cfg(target_os = "macos")]
use crate::display_switch::DisplaySwitch;
use crate::encode::EncodePipeline;
use crate::error::HostError;
use crate::input::{state::InputController, worker::InputWorker};
use crate::network::{ControlDispatcher, DataSender, NetworkManager, RetransmitCache};
use crate::rendezvous::RendezvousSettings;
use crate::session::{
    auth::HostAuthenticator, devices::DeviceRegistry, pairing::PairingHandler, HostSession,
};
use crate::ui::UiManager;
use renderd_proto::types::HostId;

/// Control messages the host may queue for Stream 0 after `SessionConfig`.
const CONTROL_QUEUE: usize = 64;

/// Main host application orchestrator.
///
/// Owns all long-lived subsystem components and drives the run loop until shutdown.
#[derive(Debug)]
pub struct HostApp {
    config: RenderdConfig,
    capture: Arc<Mutex<CapturePipeline>>,
    clock: ClockController,
    session: HostSession,
    network: NetworkManager,
    ui: UiManager,
    /// Stop when standard input closes, not only on a signal.
    exit_with_parent: bool,
    /// What each session captures.
    capture_source: CaptureSource,
    /// Print a connection code for viewers on other networks.
    invite: bool,
}

impl HostApp {
    /// Creates a new `HostApp` with all subsystems in their default initialized states,
    /// using the provided [`RenderdConfig`].
    #[must_use]
    pub fn new(config: RenderdConfig) -> Self {
        Self {
            config,
            capture: Arc::new(Mutex::new(CapturePipeline::new())),
            clock: ClockController::new(),
            session: HostSession::new(),
            network: NetworkManager::new(),
            ui: UiManager::new(),
            exit_with_parent: false,
            capture_source: CaptureSource::Screen,
            invite: false,
        }
    }

    /// Makes the daemon stop when its standard input closes.
    ///
    /// Whoever started it holds the other end of that pipe, so this ties the
    /// daemon's life to theirs.
    pub const fn set_exit_with_parent(&mut self, enabled: bool) {
        self.exit_with_parent = enabled;
    }

    /// Makes the host print a connection code for viewers on other networks
    /// and read their reply codes from standard input.
    pub const fn set_invite(&mut self, enabled: bool) {
        self.invite = enabled;
    }

    /// Sets what each session captures: the screen, or a generated test
    /// pattern where that exists.
    pub const fn set_capture_source(&mut self, source: CaptureSource) {
        self.capture_source = source;
    }

    /// Runs the host application run loop.
    ///
    /// Initializes all subsystems, spawns the QUIC server listener on the configured
    /// port, registers the mDNS `_renderd._udp.local.` service advertisement, and
    /// blocks until the process receives SIGINT or SIGTERM.
    ///
    /// On shutdown, unregisters the mDNS advertisement and closes the QUIC socket
    /// cleanly.
    ///
    /// # Errors
    ///
    /// Returns a [`HostError`] if any subsystem fails to initialize or the session
    /// is in an unexpected state on entry.
    ///
    /// # Panics
    ///
    /// Panics if the tokio runtime fails to initialize or a mutex is poisoned.
    #[allow(clippy::too_many_lines)]
    pub fn run(&mut self) -> Result<(), HostError> {
        tracing::info!("renderd-host starting subsystem initialization");

        // Verify session starts in Idle — fail fast if state is corrupted.
        if !self.session.is_idle() {
            return Err(HostError::Initialization(format!(
                "HostSession expected Idle on startup, got {}",
                self.session.state()
            )));
        }

        // Log capture pipeline status (real start is deferred until a viewer connects)
        let capture_is_running = self
            .capture
            .lock()
            .expect("CapturePipeline mutex poisoned")
            .is_running();
        tracing::info!(
            capture_running = capture_is_running,
            "Capture pipeline ready (starts on first viewer connection)"
        );

        // Log initial clock controller target interval (60 Hz default)
        let clock_interval = self.clock.target_interval();
        tracing::info!(
            target_interval_ns = clock_interval.as_nanos(),
            "Presentation clock controller initialized"
        );

        // Confirm network manager is ready
        tracing::info!(
            network_manager = ?self.network,
            "Network manager initialized"
        );

        // Confirm UI manager is ready and post startup notification
        self.ui.notifications.notify_session_started("renderd-host");
        tracing::info!("UI manager initialized (menu bar and notifications)");

        tracing::info!(
            session_state = %self.session.state(),
            "Session state machine ready — host is listening for viewer connections"
        );

        // ----------------------------------------------------------------
        // Issue #101, #105, #106: Spawn QUIC server, accept loop, mDNS advert,
        // and wire ScreenCaptureKit capture to VideoToolbox encoder.
        // ----------------------------------------------------------------

        // Generate a self-signed TLS certificate for this host's QUIC endpoint.
        let cert_gen =
            generate_simple_self_signed(vec!["renderd-host".to_string()]).map_err(|e| {
                HostError::Initialization(format!("Failed to generate self-signed cert: {e}"))
            })?;
        let cert_der = CertificateDer::from(cert_gen.cert.der().to_vec());
        let key_der = PrivateKeyDer::Pkcs8(cert_gen.key_pair.serialize_der().into());

        let tls_config = ServerTlsConfig::from_cert(vec![cert_der], key_der, None)
            .map_err(|e| HostError::Initialization(format!("TLS configuration failed: {e}")))?;

        // Build tokio runtime for connection accept loop, QUIC endpoint, and control stream processing
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| {
                HostError::Initialization(format!("Failed to build tokio runtime: {e}"))
            })?;

        // Bind QUIC server on the configured address and port inside tokio runtime context.
        let listen_port = self.config.network.listen_port;
        let bind_addr: SocketAddr = format!("{}:{listen_port}", self.config.network.bind_address)
            .parse()
            .map_err(|e| {
                HostError::Initialization(format!(
                    "Invalid bind address '{}:{}': {e}",
                    self.config.network.bind_address, listen_port
                ))
            })?;

        let initial_mtu = self.config.network.quic_mtu;
        let quic_server = rt
            .block_on(async { QuicServer::bind_with_mtu(bind_addr, tls_config, initial_mtu) })
            .map_err(|e| {
                HostError::Initialization(format!("Failed to bind QUIC server on {bind_addr}: {e}"))
            })?;

        let actual_addr = quic_server.local_addr().map_err(|e| {
            HostError::Initialization(format!("Failed to query QUIC server address: {e}"))
        })?;

        tracing::info!(
            listen_addr = %actual_addr,
            "QUIC server endpoint listening for incoming viewer connections"
        );

        // 0.0.0.0 tells nobody where to point the viewer. Print the address a viewer on
        // another machine should actually use, since `--host` is the connection path
        // that still works when mDNS cannot cross the network.
        if let Some(ip) = Self::primary_local_ip() {
            tracing::info!(
                "Connect the viewer with:  renderd-viewer --host {ip}:{}",
                actual_addr.port()
            );
        } else {
            tracing::warn!(
                "Could not determine this machine's LAN address; run `{}` \
                 and start the viewer with --host <that address>:{}",
                LAN_ADDRESS_HINT,
                actual_addr.port()
            );
        }

        // Register mDNS _renderd._udp.local. service advertisement via BonjourAdvertiser.
        // The id is kept on disk so viewers paired with this host (#139) still
        // find their pairing after a restart.
        let host_id = renderd_config::identity::load_or_create_id("host").unwrap_or_else(|e| {
            tracing::warn!("Could not keep a stable host id ({e}); using a new one for this run");
            Uuid::new_v4()
        });
        if enforce_pairing_for_peer_features(&mut self.config) {
            tracing::warn!(
                remote_input = self.config.host.remote_input,
                clipboard = self.config.host.clipboard_sync,
                file_transfer = self.config.host.file_transfer,
                audio = self.config.host.audio,
                "remote input, clipboard, file transfer or audio is on: PIN pairing is enforced"
            );
        }
        if self.invite && !self.config.crypto.require_pairing {
            self.config.crypto.require_pairing = true;
            tracing::warn!(
                "a connection code is on: PIN pairing is enforced, so the code alone cannot connect"
            );
        }
        if enforce_pairing_for_rendezvous(&mut self.config) {
            tracing::warn!(
                "a rendezvous server is set: PIN pairing is enforced, so the host code alone cannot connect"
            );
        }
        let auth = self
            .config
            .crypto
            .require_pairing
            .then(|| self.authenticator(host_id));
        let mut txt = HashMap::new();
        txt.insert("width".to_string(), "1920".to_string());
        txt.insert("height".to_string(), "1080".to_string());
        txt.insert("fps".to_string(), self.config.host.target_fps.to_string());
        txt.insert("id".to_string(), host_id.to_string());
        if let Some(label) = crate::computer_name::computer_name() {
            txt.insert("label".to_string(), label);
        }

        let service_record = ServiceRecord {
            host_id,
            name: format!("renderd-{}", &host_id.to_string()[..8]),
            addr: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: actual_addr.port(),
            txt,
        };

        let mut advertiser = Self::platform_advertiser();
        advertiser.register(&service_record).map_err(|e| {
            HostError::Initialization(format!("mDNS service registration failed: {e}"))
        })?;

        tracing::info!(
            host_id = %host_id,
            service_name = %service_record.name,
            port = actual_addr.port(),
            "mDNS service _renderd._udp.local. registered"
        );

        let session = self.session.clone();
        let host_cfg = self.config.host.clone();
        let abr_config = self.config.abr.clone();
        let menu_bar = self.ui.menu_bar.clone();
        let capture = self.capture.clone();
        let clock = self.clock.clone();
        let capture_source = self.capture_source;

        let quic_server = Arc::new(quic_server);
        let quic_server_task = Arc::clone(&quic_server);

        // Reachable from other networks through the rendezvous server. The
        // registration runs from this same endpoint, so the address the server
        // sees is the one viewers must reach.
        if let Some(settings) = RendezvousSettings::from_config(&self.config.network) {
            match renderd_rendezvous::load_or_create_code() {
                Ok(code) => {
                    tracing::info!(
                        %code,
                        server = %settings.server,
                        "Host code: {code}. From another network, connect the viewer with:  {}",
                        crate::rendezvous::viewer_command(&settings.server, code)
                    );
                    rt.spawn(crate::rendezvous::run(
                        Arc::clone(&quic_server),
                        settings,
                        code,
                        self.session.clone(),
                    ));
                }
                Err(e) => {
                    tracing::error!(
                        "Could not load or create the host code ({e}); rendezvous is off"
                    );
                }
            }
        }

        // Reachable from other networks by a connection code, with no
        // server: replies arrive on standard input.
        let replies = if self.invite {
            let (reply_tx, reply_rx) = tokio::sync::mpsc::channel(8);
            rt.spawn(crate::invite::run(
                Arc::clone(&quic_server),
                actual_addr.port(),
                reply_rx,
            ));
            Some(reply_tx)
        } else {
            None
        };

        // The display the desktop app last picked, for the running session.
        let (display_tx, display_rx) = tokio::sync::watch::channel(None);

        rt.spawn(async move {
            let dispatcher = ControlDispatcher::new();
            while let Ok(conn) = quic_server_task.accept().await {
                // One viewer at a time. A second concurrent session would spawn a second
                // DataSender pulling from the same encoder ring buffer, and the two would
                // steal frames from each other, leaving both viewers with a broken stream.
                if !session.is_idle() {
                    tracing::warn!(
                        peer = %conn.remote_address(),
                        session_state = %session.state(),
                        "Rejecting viewer: a session is already active"
                    );
                    conn.close(quinn::VarInt::from_u32(1), b"host-busy");
                    continue;
                }

                let session = session.clone();
                let host_cfg = host_cfg.clone();
                let menu_bar = menu_bar.clone();
                let dispatcher = dispatcher.clone();
                let auth = auth.clone();
                let capture = capture.clone();
                let clock = clock.clone();
                let abr_config = abr_config.clone();
                #[cfg(target_os = "macos")]
                let display_rx = display_rx.clone();
                #[cfg(not(target_os = "macos"))]
                let _ = &display_rx;

                tokio::spawn(async move {
                    let clock = clock.clone();
                    // A peer that stops answering mid-handshake must not
                    // hold a task and a connection here forever.
                    let handshake = tokio::time::timeout(
                        HANDSHAKE_TIMEOUT,
                        dispatcher.handle_connection(
                            &conn,
                            &host_cfg,
                            &abr_config,
                            &session,
                            auth.as_ref(),
                        ),
                    )
                    .await
                    .unwrap_or_else(|_| {
                        Err(HostError::Initialization(
                            "the viewer did not finish the handshake in time".to_string(),
                        ))
                    });
                    match handshake {
                        Ok((hello, cfg, abr, send_stream, mut recv_stream)) => {
                            // Transition session state to STREAMING once connected
                            if let Err(e) = session.begin_streaming() {
                                tracing::warn!(
                                    "Failed to transition session state to STREAMING: {e}"
                                );
                            }

                            menu_bar.update_status(&format!("Streaming ({})", session.state()));

                            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                            let target_fps = (cfg.frame_rate.round() as u32).max(1);

                            // Extend rather than mirror: give macOS a new display the
                            // exact size of the viewer's monitor and capture that. The
                            // handle must outlive the session — dropping it removes the
                            // display — so it is held until the connection closes.
                            let (display_width, display_height) = hello
                                .display
                                .as_ref()
                                .map_or((cfg.width, cfg.height), |d| (d.width, d.height));
                            let (target, virtual_display) = Self::select_capture_target(
                                &host_cfg,
                                capture_source,
                                display_width,
                                display_height,
                                target_fps,
                            );

                            // Activate VideoToolbox encoder & ScreenCaptureKit capture pipeline (#106).
                            //
                            // Either step failing used to just log a warning and fall
                            // through to streaming anyway. With no encoder session,
                            // EncodePipeline::encode_surface has a fallback path meant
                            // for headless test environments that emits a 128-byte
                            // zeroed "frame" marked as a keyframe — on a real macOS
                            // build that fallback was reachable in production, and the
                            // host would ship it to the viewer as if it were real
                            // video. And if capture itself failed to start, nothing
                            // ever cleared STREAMING, so every later viewer was
                            // rejected with "host-busy" until this (broken) connection
                            // eventually timed out. Neither failure is recoverable for
                            // this connection, so both now abort the session cleanly
                            // instead of pretending to stream.
                            let encode = Arc::new(EncodePipeline::new());
                            let start_bitrate = cfg.initial_bitrate_kbps;
                            // The session's size is the most the encoder will use;
                            // the governor moves it down and back up with the link.
                            // Capture stays at the session's size: VideoToolbox
                            // scales each surface to the encoder's.
                            let governor = host_cfg.adaptive_resolution.then(|| {
                                crate::scale::ResolutionGovernor::new(
                                    (cfg.width, cfg.height),
                                    target_fps,
                                    &cfg.selected_codec,
                                    crate::scale::SizePolicy::for_motion(host_cfg.smooth_motion),
                                )
                            });
                            let governor = Arc::new(Mutex::new(governor));
                            let (encode_width, encode_height) = governor
                                .lock()
                                .expect("governor mutex poisoned")
                                .as_mut()
                                .map_or((cfg.width, cfg.height), |g| g.start(start_bitrate));
                            // Building the encoder and starting capture block for
                            // up to seconds; let the runtime move the QUIC
                            // connection and control tasks off this worker first.
                            let pipeline_ready = tokio::task::block_in_place(|| match encode.init(
                                encode_width,
                                encode_height,
                                start_bitrate,
                                &cfg.selected_codec,
                                target_fps,
                            ) {
                                Ok(()) => {
                                    let mut capture_guard =
                                        capture.lock().expect("CapturePipeline mutex poisoned");
                                    // On Linux the screen and the input come
                                    // from one portal dialog, so capture must
                                    // know before it asks.
                                    capture_guard.set_remote_input(cfg.input_enabled);
                                    match capture_guard.start(
                                        target,
                                        cfg.width,
                                        cfg.height,
                                        target_fps,
                                        encode.clone(),
                                    ) {
                                        Ok(()) => {
                                            tracing::info!(
                                                ?target,
                                                width = cfg.width,
                                                height = cfg.height,
                                                encode_width,
                                                encode_height,
                                                fps = target_fps,
                                                bitrate_kbps = start_bitrate,
                                                "ScreenCaptureKit capture and VideoToolbox encoder active"
                                            );
                                            true
                                        }
                                        Err(e) => {
                                            tracing::error!("Capture pipeline start failed: {e}");
                                            false
                                        }
                                    }
                                }
                                Err(e) => {
                                    tracing::error!("Encode pipeline init failed: {e}");
                                    false
                                }
                            });

                            if !pipeline_ready {
                                Self::teardown_session(&capture, &encode, &session, &menu_bar);
                                conn.close(quinn::VarInt::from_u32(1), b"pipeline-init-failed");
                                return;
                            }
                            clock.begin_session(std::time::Duration::from_secs_f64(
                                1.0 / f64::from(target_fps),
                            ));

                            // Every datagram this session sends, held briefly so the
                            // viewer can ask for lost ones instead of a keyframe.
                            let retransmits = Arc::new(RetransmitCache::new());

                            // Replays the viewer's mouse and keyboard on the display
                            // being captured, when the session allows it. Dropping
                            // it releases everything the viewer still held.
                            let input =
                                Arc::new(Mutex::new(Self::start_input(&cfg, target)));

                            // Moves the session to another display when the app
                            // asks for it.
                            #[cfg(target_os = "macos")]
                            let switcher = {
                                let current = DisplaySwitch::id_of(target);
                                tokio::spawn(
                                    DisplaySwitch {
                                        conn: conn.clone(),
                                        choices: display_rx,
                                        capture: capture.clone(),
                                        encode: encode.clone(),
                                        input: Arc::clone(&input),
                                        cfg: cfg.clone(),
                                        fps: target_fps,
                                        smooth: host_cfg.smooth_motion,
                                        governor: Arc::clone(&governor),
                                        current,
                                        added: virtual_display.is_some().then_some(current),
                                    }
                                    .run(),
                                )
                            };

                            // Spawn Control stream reader to process VsyncReport & telemetry (#110, #111)
                            let capture_for_ctrl = capture.clone();
                            let abr_for_ctrl = abr;
                            let encode_for_ctrl = encode.clone();
                            let retransmits_for_ctrl = Arc::clone(&retransmits);
                            let conn_for_ctrl = conn.clone();
                            // Clipboard, files and audio this session allows.
                            let features = renderd_proto::SessionFeatures::from_config(&cfg);
                            // Everything the host sends on Stream 0 after
                            // SessionConfig goes through this queue, so a
                            // slow stream never blocks the sender.
                            let (control_tx, control_rx) =
                                tokio::sync::mpsc::channel(CONTROL_QUEUE);
                            tokio::spawn(renderd_net::run_control_writer(
                                send_stream,
                                control_rx,
                            ));
                            // Stops when the control reader below ends with
                            // the session.
                            let clipboard = if features.clipboard {
                                renderd_clipboard::ClipboardSync::start(
                                    host_cfg.clipboard_max_bytes,
                                    control_tx.clone(),
                                )
                            } else {
                                None
                            };
                            Self::start_file_transfer(&conn, &host_cfg, features, &control_tx);
                            // This computer's audio, while the session lasts.
                            // Opening the capture stream can block briefly.
                            let audio = tokio::task::block_in_place(|| {
                                crate::audio::AudioStream::start(features.audio, &conn)
                            });
                            tokio::spawn(async move {
                                use renderd_net::framing::recv_control;
                                use renderd_proto::generated::renderd::envelope::Payload;
                                let mut input_dropped_logged = false;
                                let mut clipboard_dropped_logged = false;
                                let mut file_result_dropped_logged = false;
                                while let Ok(envelope) = recv_control(&mut recv_stream).await {
                                    match envelope.payload {
                                        Some(Payload::VsyncReport(report)) => {
                                            match clock.on_vsync_report(&report) {
                                                Ok(Some(interval)) => {
                                                    let capture = capture_for_ctrl.clone();
                                                    tokio::task::spawn_blocking(move || {
                                                        if let Err(e) = crate::clock::apply_interval(&capture, interval) {
                                                            tracing::warn!("capture retiming failed: {e}");
                                                        }
                                                    });
                                                }
                                                Ok(None) => {}
                                                Err(e) => tracing::debug!("vsync report ignored: {e}"),
                                            }
                                        }
                                        Some(Payload::ReactiveStats(stats)) => {
                                            match abr_for_ctrl
                                                .on_reactive_stats(&stats, &encode_for_ctrl)
                                            {
                                                Ok(decision) => Self::follow_link_with_size(
                                                    &governor,
                                                    decision,
                                                    &encode_for_ctrl,
                                                    &capture_for_ctrl,
                                                ),
                                                Err(e) => {
                                                    tracing::debug!("reactive stats ignored: {e}");
                                                }
                                            }
                                        }
                                        Some(Payload::PeriodicStats(stats)) => {
                                            let _ = abr_for_ctrl
                                                .on_periodic_stats(&stats, &encode_for_ctrl);
                                        }
                                        Some(Payload::KeyframeRequest(_)) => {
                                            abr_for_ctrl.on_keyframe_request(&encode_for_ctrl);
                                        }
                                        Some(Payload::Nack(nack)) => {
                                            Self::answer_nack(
                                                &nack,
                                                &conn_for_ctrl,
                                                &retransmits_for_ctrl,
                                                encode_for_ctrl.link(),
                                            );
                                        }
                                        Some(Payload::Input(event)) => {
                                            let input =
                                                input.lock().expect("input mutex poisoned");
                                            if let Some(input) = input.as_ref() {
                                                input.send(event);
                                            } else if !input_dropped_logged {
                                                input_dropped_logged = true;
                                                tracing::debug!(
                                                    "Viewer sent input but input is off for this session; dropping it"
                                                );
                                            }
                                        }
                                        Some(Payload::Clipboard(update)) => {
                                            if features.clipboard {
                                                // Handed to the clipboard
                                                // thread; this never waits.
                                                if let Some(clipboard) = &clipboard {
                                                    clipboard.apply(update);
                                                }
                                            } else if !clipboard_dropped_logged {
                                                clipboard_dropped_logged = true;
                                                tracing::debug!(
                                                    "Viewer sent a clipboard update but clipboard sync is off for this session; dropping it"
                                                );
                                            }
                                        }
                                        Some(Payload::FileResult(result)) => {
                                            if features.files {
                                                renderd_net::file_session::log_file_result(
                                                    &result,
                                                );
                                            } else if !file_result_dropped_logged {
                                                file_result_dropped_logged = true;
                                                tracing::debug!(
                                                    "Viewer sent a file result but file transfer is off for this session; dropping it"
                                                );
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                                // The stream closed with the connection: release
                                // every key and button the viewer still held. The
                                // join waits for queued events, so keep it off the
                                // runtime's workers.
                                let held = input.lock().expect("input mutex poisoned").take();
                                if let Some(input) = held {
                                    tokio::task::spawn_blocking(move || drop(input));
                                }
                            });

                            // Spawn DataSender task to transmit encoded ring buffer frames over QUIC datagrams (#107)
                            let data_sender = DataSender::new();
                            let data_conn = conn.clone();
                            let encode_rx = encode.receiver();
                            let shutdown_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
                            let sender_shutdown = Arc::clone(&shutdown_flag);
                            let encode_for_sender = encode.clone();
                            let request_keyframe: Arc<dyn Fn() + Send + Sync> =
                                Arc::new(move || encode_for_sender.force_keyframe());
                            let link_for_sender = Arc::clone(encode.link());
                            tokio::spawn(async move {
                                data_sender
                                    .run_loop(
                                        data_conn,
                                        encode_rx,
                                        sender_shutdown,
                                        request_keyframe,
                                        link_for_sender,
                                        retransmits,
                                    )
                                    .await;
                            });

                            // Tear the session down when the viewer goes away. Without this
                            // the sender task outlives the connection forever and the host
                            // stays in STREAMING, refusing every later viewer.
                            let reason = renderd_net::closed_or_silent(&conn).await;
                            shutdown_flag.store(true, std::sync::atomic::Ordering::Relaxed);
                            drop(control_tx);
                            // A switch under way must not start capture again
                            // after the teardown below.
                            #[cfg(target_os = "macos")]
                            let _ = switcher.await;
                            // Stopping capture joins its thread.
                            if let Some(audio) = audio {
                                tokio::task::block_in_place(|| drop(audio));
                            }
                            tracing::info!(
                                peer = %conn.remote_address(),
                                %reason,
                                "Viewer disconnected — stopping capture and returning to IDLE"
                            );
                            Self::teardown_session(&capture, &encode, &session, &menu_bar);
                        }
                        Err(e) => {
                            // A failed handshake never took the session: it
                            // is claimed only as the last step. Tearing down
                            // here would stop the session of another viewer
                            // whose connection was accepted at the same time,
                            // such as a second path a viewer tried and dropped.
                            tracing::warn!(
                                peer = %conn.remote_address(),
                                "Stream 0 handshake failed: {e}"
                            );
                        }
                    }
                });
            }
        });

        // Reflect listening state in the menu bar.
        self.ui.menu_bar.update_status("Idle — Listening");

        tracing::info!(
            "renderd-host subsystems initialized — entering run loop (press Ctrl+C to stop)"
        );

        // Block the current thread until SIGINT or SIGTERM is received.
        Self::wait_for_shutdown(self.exit_with_parent, replies, display_tx)?;

        // ----------------------------------------------------------------
        // Graceful shutdown: unregister mDNS, stop capture, close QUIC socket.
        // ----------------------------------------------------------------
        tracing::info!("Unregistering mDNS service advertisement");
        if let Err(e) = advertiser.unregister() {
            tracing::warn!("mDNS unregister error (non-fatal): {e}");
        }

        if let Ok(mut guard) = self.capture.lock() {
            let _ = guard.stop();
        }
        self.session.reset();

        tracing::info!(addr = %actual_addr, "Closing QUIC server endpoint");
        quic_server.close(0, b"host-shutdown");
        rt.shutdown_background();

        tracing::info!("renderd-host shutdown complete");
        Ok(())
    }

    /// Moves the encoder to the size `governor` picks for `decision`'s bitrate.
    ///
    /// Rebuilding the encoder takes tens of milliseconds and waits for the old
    /// session's last frames, so it runs on a blocking thread.
    fn follow_link_with_size(
        shared: &Arc<Mutex<Option<crate::scale::ResolutionGovernor>>>,
        decision: renderd_abr::BitrateDecision,
        encode: &Arc<EncodePipeline>,
        capture: &Arc<Mutex<CapturePipeline>>,
    ) {
        use renderd_abr::AbrState;

        // Taken while another resize or a switch to another display is under
        // way. The next report is half a second off.
        let Ok(mut guard) = shared.try_lock() else {
            return;
        };
        let Some(governor) = guard.as_mut() else {
            return;
        };
        let congested = matches!(decision.state, AbrState::Backoff | AbrState::Panic);
        let from = governor.current();
        let Some((width, height)) = governor.update(
            decision.target_bitrate_kbps.0,
            congested,
            std::time::Instant::now(),
        ) else {
            return;
        };
        drop(guard);
        tracing::info!(
            from = ?from,
            width,
            height,
            bitrate_kbps = decision.target_bitrate_kbps.0,
            "Resizing the stream to fit the link"
        );
        let encode = Arc::clone(encode);
        let capture = Arc::clone(capture);
        let shared = Arc::clone(shared);
        tokio::task::spawn_blocking(move || {
            // Held until the encoder has the size, so that a switch to another
            // display cannot be undone by a resize meant for the last one.
            let governor = shared.lock().expect("governor mutex poisoned");
            if governor
                .as_ref()
                .map(crate::scale::ResolutionGovernor::current)
                != Some((width, height))
            {
                return;
            }
            let resized = encode.reconfigure(width, height);
            drop(governor);
            match resized {
                Ok(true) if height > from.1 => {
                    if let Ok(capture) = capture.lock() {
                        capture.on_resize(&encode);
                    }
                }
                Ok(_) => {}
                Err(e) => tracing::warn!("encoder resize failed: {e}"),
            }
        });
    }

    /// Resends the fragments a viewer reported lost.
    ///
    /// A request repeated within one round trip of the last answer most likely
    /// crossed it on the wire, so those fragments are not sent twice.
    fn answer_nack(
        nack: &renderd_proto::generated::renderd::Nack,
        connection: &quinn::Connection,
        retransmits: &RetransmitCache,
        link: &crate::network::LinkPressure,
    ) {
        let now = std::time::Instant::now();
        let min_gap = connection.rtt();
        for frame in &nack.frames {
            for datagram in
                retransmits.take_for_resend(frame.frame_id, &frame.frag_ids, now, min_gap)
            {
                if connection
                    .send_datagram(link.track_video(datagram))
                    .is_err()
                {
                    return;
                }
            }
        }
    }

    /// Builds the viewer authenticator used when `require_pairing = true` (#139).
    ///
    /// The PIN for a new viewer goes to the log, the menu bar and a
    /// notification.
    fn authenticator(&self, host_id: Uuid) -> HostAuthenticator {
        let keychain = renderd_keychain::platform_store().unwrap_or_else(|| {
            tracing::warn!(
                "No credential store on this platform: pairings last only until the host stops"
            );
            Arc::new(renderd_keychain::MockKeychain::new())
        });
        let menu_bar = self.ui.menu_bar.clone();
        let notifications = self.ui.notifications.clone();
        tracing::info!("require_pairing is on: viewers must pair with a PIN before streaming");
        HostAuthenticator::new(
            HostId(host_id),
            DeviceRegistry::new(keychain.clone()),
            PairingHandler::new(keychain),
            Arc::new(move |pin: Option<&str>| {
                if let Some(pin) = pin {
                    tracing::warn!(
                        "Pairing PIN: {pin}. On the viewer, run: renderd-viewer --pin {pin} (valid 60 s)"
                    );
                    notifications.notify_pairing_pin(pin);
                }
                menu_bar.set_pin(pin);
            }),
        )
    }

    /// Returns this machine's primary outbound IPv4 address, or `None` if it has no route.
    ///
    /// Asks the OS routing table which local interface would be used to reach the wider
    /// network. A connected UDP socket sends no packets — `connect` on a datagram socket
    /// only fixes the peer address and resolves the route — so nothing leaves the machine.
    fn primary_local_ip() -> Option<IpAddr> {
        let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
        socket.connect("192.0.2.1:80").ok()?;
        let ip = socket.local_addr().ok()?.ip();
        (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
    }

    /// Chooses what to capture for a viewer of `width` × `height` at `fps`.
    ///
    /// In extend mode this creates a virtual display and returns its handle, which the
    /// caller must keep alive for the session. Falls back to mirroring the main
    /// display if the virtual display cannot be created, so a viewer always gets
    /// *something* rather than a black window. The screen is the only source
    /// here.
    #[cfg(target_os = "macos")]
    fn select_capture_target(
        host_cfg: &renderd_config::HostConfig,
        _source: CaptureSource,
        width: u32,
        height: u32,
        fps: u32,
    ) -> (CaptureTarget, Option<renderd_sc_sys::VirtualDisplay>) {
        use renderd_sc_sys::{VirtualDisplay, VirtualDisplayConfig};

        if !host_cfg.extend_display {
            return (Self::mirror_target(host_cfg), None);
        }

        let vd_cfg = VirtualDisplayConfig::new(width, height, fps);
        match VirtualDisplay::create("Renderd Display", vd_cfg) {
            Ok(display) => {
                let id = display.display_id();
                (CaptureTarget::Display(id), Some(display))
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "Could not create a virtual display; mirroring the main display instead"
                );
                (Self::mirror_target(host_cfg), None)
            }
        }
    }

    /// Chooses what to capture: the test pattern when `source` asks for it,
    /// otherwise a virtual monitor in extend mode or the display to mirror.
    ///
    /// The compositor creates the virtual monitor when capture starts and
    /// removes it when capture stops, so there is no handle to hold here.
    #[cfg(target_os = "linux")]
    const fn select_capture_target(
        host_cfg: &renderd_config::HostConfig,
        source: CaptureSource,
        _width: u32,
        _height: u32,
        _fps: u32,
    ) -> (CaptureTarget, Option<()>) {
        match source {
            CaptureSource::TestPattern => (CaptureTarget::TestPattern, None),
            CaptureSource::Screen if host_cfg.extend_display => {
                (CaptureTarget::VirtualMonitor, None)
            }
            CaptureSource::Screen => (Self::mirror_target(host_cfg), None),
        }
    }

    /// Chooses what to capture: in extend mode a virtual monitor from the
    /// Virtual Display Driver, held for the session; otherwise, or when the
    /// driver is missing, the display to mirror.
    #[cfg(target_os = "windows")]
    fn select_capture_target(
        host_cfg: &renderd_config::HostConfig,
        _source: CaptureSource,
        width: u32,
        height: u32,
        _fps: u32,
    ) -> (CaptureTarget, Option<crate::vdd::VirtualDisplay>) {
        if !host_cfg.extend_display {
            return (Self::mirror_target(host_cfg), None);
        }
        match crate::vdd::VirtualDisplay::create(width, height) {
            Ok(display) => (CaptureTarget::Display(display.display_id()), Some(display)),
            Err(e) => {
                tracing::warn!(
                    "Extend needs a virtual monitor, and {e}. Mirroring the main display instead."
                );
                (Self::mirror_target(host_cfg), None)
            }
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    const fn select_capture_target(
        host_cfg: &renderd_config::HostConfig,
        _source: CaptureSource,
        _width: u32,
        _height: u32,
        _fps: u32,
    ) -> (CaptureTarget, Option<()>) {
        (Self::mirror_target(host_cfg), None)
    }

    /// The display remote input lands on when capturing `target`: the
    /// captured display itself (0 for the main display), or `None` when the
    /// target is not a host display input can reach.
    ///
    /// On Linux input lands on whatever screen the portal shares, a monitor
    /// or a virtual one, so the number only says input can reach it; the
    /// test pattern is no screen at all.
    #[allow(unreachable_patterns)]
    const fn input_display(target: CaptureTarget) -> Option<u32> {
        match target {
            CaptureTarget::MainDisplay => Some(0),
            CaptureTarget::Display(id) => Some(id),
            #[cfg(target_os = "linux")]
            CaptureTarget::VirtualMonitor => Some(0),
            _ => None,
        }
    }

    /// Starts file transfer for one session: receives the viewer's files
    /// into the inbox and sends the outbox, reporting results on Stream 0
    /// through `control`. With files off for the session, the viewer's file
    /// streams are refused unread.
    fn start_file_transfer(
        conn: &quinn::Connection,
        host_cfg: &renderd_config::HostConfig,
        features: renderd_proto::SessionFeatures,
        control: &tokio::sync::mpsc::Sender<renderd_proto::generated::renderd::Envelope>,
    ) {
        use renderd_net::file_session;

        if !features.files {
            tokio::spawn(file_session::refuse_file_streams(conn.clone()));
            return;
        }
        let inbox = host_cfg.file_inbox_dir();
        tracing::info!(
            inbox = ?inbox,
            outbox = ?host_cfg.file_outbox,
            max_file_bytes = host_cfg.max_file_bytes,
            "File transfer on for this session"
        );
        tokio::spawn(file_session::receive_file_streams(
            conn.clone(),
            inbox,
            host_cfg.max_file_bytes,
            control.clone(),
        ));
        if let Some(outbox) = host_cfg.file_outbox.clone() {
            tokio::spawn(file_session::run_outbox(
                conn.clone(),
                outbox,
                host_cfg.max_file_bytes,
                std::sync::Arc::new(file_session::TransferIds::new()),
            ));
        }
    }

    /// Starts replaying the viewer's input on the display `target` captures,
    /// when `cfg` turned input on for the session.
    ///
    /// The viewer was told input is on, so a failure here only means its
    /// events are dropped; it is logged as a warning.
    pub(crate) fn start_input(
        cfg: &renderd_proto::generated::renderd::SessionConfig,
        target: CaptureTarget,
    ) -> Option<InputWorker> {
        if !cfg.input_enabled {
            return None;
        }
        let Some(display_id) = Self::input_display(target) else {
            tracing::warn!(
                ?target,
                "Remote input cannot reach this capture target; input dropped"
            );
            return None;
        };
        let injector = match crate::input::platform_injector(display_id) {
            Ok(injector) => injector,
            Err(e) => {
                tracing::warn!("Remote input could not start: {e}");
                return None;
            }
        };
        // Precise scroll deltas arrive in pixels of the session size, the
        // SessionConfig width and height, never of the frames the viewer
        // decodes: the resolution governor changes the encode size during the
        // session, but this conversion must not follow it.
        let controller = InputController::new(injector)
            .with_keymap(crate::input::platform_keymap())
            .with_session_size(cfg.width, cfg.height);
        match InputWorker::spawn(controller) {
            Ok(worker) => {
                tracing::info!(display_id, "Replaying the viewer's mouse and keyboard");
                Some(worker)
            }
            Err(e) => {
                tracing::warn!("Remote input thread did not start: {e}");
                None
            }
        }
    }

    /// The mDNS advertiser for this operating system.
    #[cfg(target_os = "macos")]
    fn platform_advertiser() -> Box<dyn Advertiser> {
        Box::new(renderd_discovery::BonjourAdvertiser::new())
    }

    /// The mDNS advertiser for this operating system.
    #[cfg(target_os = "linux")]
    fn platform_advertiser() -> Box<dyn Advertiser> {
        Box::new(renderd_discovery::MdnsAdvertiser::new())
    }

    /// The mDNS advertiser for this operating system. None is built in here
    /// yet, so viewers must connect with `--host`.
    #[cfg(target_os = "windows")]
    fn platform_advertiser() -> Box<dyn Advertiser> {
        Box::new(renderd_discovery::WinDnsAdvertiser::new())
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    fn platform_advertiser() -> Box<dyn Advertiser> {
        tracing::warn!("No mDNS advertiser on this platform; viewers must use --host");
        Box::new(NoAdvertiser)
    }

    /// The display to mirror: `display_id` from the config, or the main display when 0.
    const fn mirror_target(host_cfg: &renderd_config::HostConfig) -> CaptureTarget {
        if host_cfg.display_id == 0 {
            CaptureTarget::MainDisplay
        } else {
            CaptureTarget::Display(host_cfg.display_id)
        }
    }

    /// Stops capture, releases the encoder, returns the session to `IDLE`, and reflects
    /// that in the menu bar.
    ///
    /// Safe to call from either the disconnect path or the handshake-failure path.
    fn teardown_session(
        capture: &Arc<Mutex<CapturePipeline>>,
        encode: &Arc<EncodePipeline>,
        session: &HostSession,
        menu_bar: &crate::ui::MenuBar,
    ) {
        if let Ok(mut guard) = capture.lock() {
            if let Err(e) = guard.stop() {
                tracing::warn!("Capture pipeline stop failed: {e}");
            }
        } else {
            tracing::error!("CapturePipeline mutex poisoned during teardown");
        }
        encode.shutdown();
        session.reset();
        menu_bar.update_status("Idle — Listening");
    }

    /// Blocks until SIGINT (Ctrl+C) or SIGTERM is received, or, with
    /// `exit_with_parent`, until standard input closes.
    ///
    /// With `replies`, each line of standard input is read as a viewer's
    /// reply code and sent there.
    fn wait_for_shutdown(
        exit_with_parent: bool,
        replies: Option<tokio::sync::mpsc::Sender<renderd_rendezvous::Invite>>,
        displays: tokio::sync::watch::Sender<Option<u32>>,
    ) -> Result<(), HostError> {
        use std::sync::atomic::{AtomicBool, Ordering};

        let stop = Arc::new(AtomicBool::new(false));

        if exit_with_parent || replies.is_some() {
            let stop_clone = Arc::clone(&stop);
            std::thread::spawn(move || {
                use std::io::BufRead;
                // The app writes nothing here but reply codes and display
                // choices. The read only ends when the other end is gone.
                let mut stdin = std::io::stdin().lock();
                let mut line = String::new();
                while matches!(stdin.read_line(&mut line), Ok(read) if read > 0) {
                    if let Some(id) = crate::display_switch::parse_command(&line) {
                        let _ = displays.send(Some(id));
                    } else if let Some(tx) = &replies {
                        if let Some(reply) = crate::invite::parse_reply(&line) {
                            let _ = tx.try_send(reply);
                        }
                    }
                    line.clear();
                }
                if exit_with_parent {
                    tracing::info!(
                        "Standard input closed; the parent is gone, stopping renderd-host"
                    );
                    stop_clone.store(true, Ordering::SeqCst);
                }
            });
        }

        let stop_clone = Arc::clone(&stop);
        ctrlc::set_handler(move || {
            tracing::info!("Received shutdown signal — stopping renderd-host");
            stop_clone.store(true, Ordering::SeqCst);
        })
        .map_err(|e| HostError::Initialization(format!("Failed to install signal handler: {e}")))?;

        while !stop.load(Ordering::SeqCst) {
            std::thread::park_timeout(std::time::Duration::from_millis(250));
        }

        Ok(())
    }
}

/// Time a viewer has to finish the Stream 0 handshake, pairing included.
/// The session is claimed only as its last step, so a timeout never leaves
/// it half taken.
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Turns on PIN pairing when remote input, clipboard sync, file transfer or
/// audio is on, so only a viewer that paired with this host can use them.
/// Returns whether any of them is on.
const fn enforce_pairing_for_peer_features(config: &mut RenderdConfig) -> bool {
    let needed = config.host.needs_pairing();
    if needed {
        config.crypto.require_pairing = true;
    }
    needed
}

/// Turns on PIN pairing when a rendezvous server is set. A host code is not a
/// secret and the relay sits in the middle of the path, so only pairing,
/// bound to the session's TLS keys, keeps strangers out. Returns whether a
/// rendezvous server is set.
const fn enforce_pairing_for_rendezvous(config: &mut RenderdConfig) -> bool {
    let on = config.network.rendezvous.is_some();
    if on {
        config.crypto.require_pairing = true;
    }
    on
}

/// Shell command that prints this machine's LAN address, for the `--host` hint.
#[cfg(target_os = "linux")]
const LAN_ADDRESS_HINT: &str = "hostname -I";

/// Shell command that prints this machine's LAN address, for the `--host` hint.
#[cfg(target_os = "macos")]
const LAN_ADDRESS_HINT: &str = "ipconfig getifaddr en0";

/// Shell command that prints this machine's LAN address, for the `--host` hint.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const LAN_ADDRESS_HINT: &str = "ipconfig";

/// Stands in for an mDNS advertiser where the platform has none.
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
struct NoAdvertiser;

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
impl Advertiser for NoAdvertiser {
    fn register(
        &mut self,
        _record: &ServiceRecord,
    ) -> Result<(), renderd_discovery::DiscoveryError> {
        Ok(())
    }

    fn unregister(&mut self) -> Result<(), renderd_discovery::DiscoveryError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The advertised address must be something a viewer on another machine can dial:
    /// never loopback, never 0.0.0.0.
    #[test]
    fn test_primary_local_ip_is_routable_or_absent() {
        if let Some(ip) = HostApp::primary_local_ip() {
            assert!(!ip.is_loopback(), "must not advertise loopback: {ip}");
            assert!(!ip.is_unspecified(), "must not advertise 0.0.0.0: {ip}");
        }
    }

    /// A config whose owner turned PIN pairing off.
    fn without_pairing() -> RenderdConfig {
        let mut config = RenderdConfig::default();
        config.crypto.require_pairing = false;
        config
    }

    #[test]
    fn test_remote_input_forces_pin_pairing() {
        let mut config = without_pairing();
        assert!(!enforce_pairing_for_peer_features(&mut config));
        assert!(!config.crypto.require_pairing);

        config.host.remote_input = true;
        assert!(enforce_pairing_for_peer_features(&mut config));
        assert!(config.crypto.require_pairing);
    }

    #[test]
    fn test_clipboard_files_and_audio_force_pin_pairing() {
        let switches: [fn(&mut renderd_config::HostConfig); 3] = [
            |h| h.clipboard_sync = true,
            |h| h.file_transfer = true,
            |h| h.audio = true,
        ];
        for turn_on in switches {
            let mut config = without_pairing();
            turn_on(&mut config.host);
            assert!(enforce_pairing_for_peer_features(&mut config));
            assert!(config.crypto.require_pairing);
        }
    }

    #[test]
    fn test_rendezvous_forces_pin_pairing() {
        let mut config = without_pairing();
        assert!(!enforce_pairing_for_rendezvous(&mut config));
        assert!(!config.crypto.require_pairing);

        config.network.rendezvous = Some("relay.example.com:7300".to_string());
        assert!(enforce_pairing_for_rendezvous(&mut config));
        assert!(config.crypto.require_pairing);
    }

    #[test]
    fn test_host_app_instantiation() {
        let config = RenderdConfig::default();
        let app = HostApp::new(config);
        assert!(app.session.is_idle());
    }

    #[test]
    fn test_input_follows_the_captured_display() {
        assert_eq!(HostApp::input_display(CaptureTarget::MainDisplay), Some(0));
        assert_eq!(HostApp::input_display(CaptureTarget::Display(7)), Some(7));
        #[cfg(target_os = "linux")]
        {
            assert_eq!(HostApp::input_display(CaptureTarget::TestPattern), None);
            assert_eq!(
                HostApp::input_display(CaptureTarget::VirtualMonitor),
                Some(0)
            );
        }
    }

    #[test]
    fn test_input_does_not_start_when_the_session_has_it_off() {
        let cfg = renderd_proto::generated::renderd::SessionConfig::default();
        assert!(HostApp::start_input(&cfg, CaptureTarget::MainDisplay).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_linux_capture_target_follows_mode_and_source() {
        let target = |extend_display, source| {
            let cfg = renderd_config::HostConfig {
                extend_display,
                ..renderd_config::HostConfig::default()
            };
            HostApp::select_capture_target(&cfg, source, 1920, 1080, 60).0
        };
        assert_eq!(
            target(false, CaptureSource::Screen),
            CaptureTarget::MainDisplay
        );
        assert_eq!(
            target(true, CaptureSource::Screen),
            CaptureTarget::VirtualMonitor
        );
        assert_eq!(
            target(true, CaptureSource::TestPattern),
            CaptureTarget::TestPattern
        );
    }
}
