//! Application lifecycle and winit event loop handler.
//!
//! # Redraw model
//!
//! The viewer presents exactly when there is something new to show. A decoded
//! frame arriving on the receive task sends a [`WakeReason::Frame`] through the
//! event-loop proxy, which is the only thing that schedules a redraw; between
//! frames the event loop sleeps in `ControlFlow::Wait`.
//!
//! The previous version called `request_redraw()` unconditionally from
//! `about_to_wait`, which is invoked every time the loop wakes for any reason. On
//! a machine with nothing else to do that is a spin loop: it pinned a CPU core at
//! 100%, starved the decode and network tasks, and was the main reason scrolling
//! looked like a slideshow.
//!
//! # Remote input
//!
//! When the host's `SessionConfig.input_enabled` is true, the network task
//! publishes an input sink through a [`SessionLink`] and wakes the loop with
//! [`WakeReason::InputChanged`]. Window events then go through an
//! [`InputForwarder`] to the Stream 0 writer task, which sends them as
//! `Envelope::Input`. While a coalesced pointer move waits, the loop wakes on
//! a short timer instead of sleeping in `ControlFlow::Wait`.

use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::watch;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::WindowId;

use crate::config::ViewerAppConfig;
use crate::decoder::{DecodedFrame, Decoder, NullDecoder};
use crate::discovery::DiscoveryManager;
use crate::error::ViewerError;
use crate::frame_queue::FrameQueue;
use crate::input::forward::{
    input_channel, InputForwarder, InputSource, SessionInput, SessionLink,
};
use crate::network::{DatagramReceiver, ViewerControlClient};
use crate::platform::init_platform;
use crate::reconnect::ReconnectWatchdog;
use crate::renderer::{Renderer, SoftRenderer, ViewportSize};
use crate::state::AppState;
use crate::ui::{StatusOverlay, SystemTrayManager};
use crate::window::WindowSystem;

/// Delay before the first reconnect attempt after a host stream ends.
const INITIAL_RECONNECT_BACKOFF: std::time::Duration = std::time::Duration::from_millis(250);

/// Pause between two rounds of dialling a connection code. Each round takes a
/// few seconds itself; the host's punches arrive whenever the person pastes
/// the reply code there.
const INVITE_RETRY: std::time::Duration = std::time::Duration::from_secs(1);

/// How soon the event loop wakes again while a coalesced pointer move waits
/// to go to the host.
const POINTER_TICK: std::time::Duration = std::time::Duration::from_millis(4);

/// Upper bound on the exponential reconnect backoff.
const MAX_RECONNECT_BACKOFF: std::time::Duration = std::time::Duration::from_secs(5);

/// Time the host has to finish the Stream 0 handshake, pairing included.
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Waits out the watchdog's backoff, or less when its host appears elsewhere.
async fn wait_to_retry(watchdog: &ReconnectWatchdog, discovery: &DiscoveryManager) {
    let until = tokio::time::Instant::now() + watchdog.current_backoff();
    while tokio::time::Instant::now() < until && !watchdog.has_moved(&discovery.snapshot()) {
        let step = tokio::time::Instant::now() + std::time::Duration::from_millis(100);
        tokio::time::sleep_until(step.min(until)).await;
    }
}

/// Control messages other tasks and threads may queue for Stream 0 after
/// `SessionConfig`, such as clipboard changes.
const CONTROL_QUEUE: usize = 64;

/// Messages the background tasks send to wake the event loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeReason {
    /// A decoded frame was pushed into the queue; present it.
    Frame,
    /// The connection state changed; refresh the status overlay.
    ConnectionChanged,
    /// The session's input state changed; read it from the session link.
    InputChanged,
    /// Whoever started the viewer is gone; close as if the window was closed.
    Quit,
}

/// Read on the window thread. Window dimensions only apply when the
/// platform cannot identify a monitor, e.g. on a headless display.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PhysicalDisplay {
    size: PhysicalSize<u32>,
    millihertz: u32,
}

impl PhysicalDisplay {
    fn for_window(
        monitor: Option<PhysicalSize<u32>>,
        window: PhysicalSize<u32>,
        refresh: Option<u32>,
    ) -> Self {
        let size = monitor
            .filter(|s| s.width > 0 && s.height > 0)
            .unwrap_or(window);
        Self {
            size,
            millihertz: refresh.filter(|&hz| hz > 0).unwrap_or(60_000),
        }
    }

    const fn ready(&self) -> bool {
        self.size.width > 0 && self.size.height > 0
    }

    #[allow(clippy::cast_precision_loss)]
    fn info(self) -> renderd_proto::generated::renderd::DisplayInfo {
        renderd_proto::generated::renderd::DisplayInfo {
            width: self.size.width,
            height: self.size.height,
            refresh_rate: self.millihertz as f32 / 1_000.0,
            vrr_supported: false,
        }
    }
}

/// Main application orchestrator managing lifecycle, windowing, rendering, and decoding.
pub struct App {
    config: ViewerAppConfig,
    state: AppState,
    window_system: Option<WindowSystem>,
    renderer: Box<dyn Renderer>,
    decoder: Box<dyn Decoder>,
    frame_queue: Arc<FrameQueue>,
    discovery: DiscoveryManager,
    tray: SystemTrayManager,
    /// The message shown while reconnecting.
    overlay: StatusOverlay,
    /// The newest picture shown, to draw the overlay over.
    last_frame: Option<DecodedFrame>,
    /// The D3D11 device shared by the hardware decoder and the GPU presenter.
    #[cfg(target_os = "windows")]
    gpu: Option<std::sync::Arc<crate::gpu::D3d11Context>>,
    /// Whether `renderer` is currently the GPU presenter, which falls back to
    /// the software renderer if it fails.
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    gpu_presenter: bool,
    /// Latest physical monitor for the handshake, reconnects and vsync.
    display: watch::Sender<PhysicalDisplay>,
    /// The current session's input state, published by the network task.
    session_link: SessionLink,
    /// Turns window input into events for the host.
    input: InputForwarder,
    /// Whether the local cursor is hidden because the host draws its own.
    cursor_hidden: bool,
    /// Where files dropped on the window go, while file transfer is on for
    /// the session.
    file_drops: Option<crate::network::files::DropSender>,
}

/// The next event from `source`, or never when there is none.
async fn next_input(
    source: &mut Option<InputSource>,
) -> Option<renderd_proto::generated::renderd::InputEvent> {
    match source {
        Some(source) => source.recv().await,
        None => std::future::pending().await,
    }
}

impl App {
    /// Creates a new [`App`] instance with the provided configuration and default null engines.
    #[must_use]
    pub fn new(config: ViewerAppConfig) -> Self {
        #[cfg(target_os = "macos")]
        let decoder: Box<dyn Decoder> = Box::new(crate::decode::VideoToolboxDecoder::new());
        #[cfg(target_os = "windows")]
        let gpu = Self::d3d11_context(&config);
        #[cfg(target_os = "windows")]
        let decoder: Box<dyn Decoder> = match config.decoder_backend {
            crate::cli::DecoderBackend::Mf => Box::new(
                gpu.clone()
                    .map_or_else(crate::decode::MediaFoundationDecoder::new, |d3d| {
                        crate::decode::MediaFoundationDecoder::with_d3d11(d3d)
                    }),
            ),
            crate::cli::DecoderBackend::D3d12 => Box::new(crate::decode::D3D12Decoder::new()),
        };
        #[cfg(target_os = "windows")]
        let gpu_presenter =
            gpu.is_some() && config.renderer_choice == crate::cli::RendererChoice::Auto;
        #[cfg(target_os = "windows")]
        let renderer: Box<dyn Renderer> = match gpu.clone() {
            Some(d3d) if gpu_presenter => Box::new(crate::render::D3d11Presenter::new(
                d3d,
                config.config.viewer.vsync,
            )),
            _ => Box::new(SoftRenderer::new()),
        };
        #[cfg(target_os = "linux")]
        let gpu_presenter = Self::wants_gpu_presenter(&config);
        #[cfg(target_os = "linux")]
        let renderer: Box<dyn Renderer> = if gpu_presenter {
            Box::new(crate::render::WgpuPresenter::new(
                config.config.viewer.vsync,
            ))
        } else {
            Box::new(SoftRenderer::new())
        };
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        let renderer: Box<dyn Renderer> = Box::new(SoftRenderer::new());
        #[cfg(target_os = "linux")]
        let decoder: Box<dyn Decoder> = Box::new(crate::decode::FfmpegDecoder::new(
            config.config.viewer.hw_accel,
        ));
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        let decoder: Box<dyn Decoder> = Box::new(NullDecoder::new());

        Self {
            config,
            state: AppState::new(),
            window_system: None,
            renderer,
            decoder,
            frame_queue: Arc::new(FrameQueue::new(3)),
            discovery: DiscoveryManager::new(),
            tray: SystemTrayManager::new(),
            overlay: StatusOverlay::new(),
            last_frame: None,
            #[cfg(target_os = "windows")]
            gpu,
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            gpu_presenter,
            display: watch::Sender::new(PhysicalDisplay::default()),
            session_link: SessionLink::default(),
            file_drops: None,
            input: InputForwarder::new(),
            cursor_hidden: false,
        }
    }

    /// The D3D11 device for hardware decode and GPU presentation, unless
    /// `viewer.hw_accel` is off or no device can be created.
    #[cfg(target_os = "windows")]
    fn d3d11_context(config: &ViewerAppConfig) -> Option<std::sync::Arc<crate::gpu::D3d11Context>> {
        if !config.config.viewer.hw_accel {
            tracing::info!("viewer.hw_accel is off; decoding and presenting in software");
            return None;
        }
        match crate::gpu::D3d11Context::new() {
            Ok(d3d) => Some(d3d),
            Err(e) => {
                tracing::warn!("No D3D11 device ({e}); decoding and presenting in software");
                None
            }
        }
    }

    /// Whether to present with wgpu: `--renderer auto` and `viewer.hw_accel`
    /// on. Decoded frames arrive in system memory either way, so this is the
    /// only GPU switch on Linux.
    #[cfg(target_os = "linux")]
    fn wants_gpu_presenter(config: &ViewerAppConfig) -> bool {
        if config.renderer_choice != crate::cli::RendererChoice::Auto {
            return false;
        }
        if !config.config.viewer.hw_accel {
            tracing::info!("viewer.hw_accel is off; presenting in software");
            return false;
        }
        true
    }

    /// Replaces a failed GPU presenter with the software renderer. On Windows
    /// it also tells the decoder to hand out frames in system memory from now
    /// on, since only the GPU presenter can show a frame left on the GPU.
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    fn fall_back_to_soft_renderer(&mut self, reason: &ViewerError) {
        if !self.gpu_presenter {
            return;
        }
        tracing::warn!("GPU presenter failed ({reason}); falling back to the software renderer");
        self.gpu_presenter = false;
        #[cfg(target_os = "windows")]
        if let Some(ref d3d) = self.gpu {
            d3d.set_gpu_frames(false);
        }
        let _ = self.renderer.shutdown();
        self.renderer = Box::new(SoftRenderer::new());
        if let Some(ref ws) = self.window_system {
            let viewport = ws.viewport_size();
            if let Err(e) = self
                .renderer
                .attach_window(ws.window().clone())
                .and_then(|()| self.renderer.initialize(viewport))
            {
                tracing::error!("Software renderer also failed to start: {e}");
            }
        }
    }

    fn update_display(&self) {
        let Some(ws) = &self.window_system else {
            return;
        };
        let window = ws.window();
        let monitor = window
            .current_monitor()
            .or_else(|| window.primary_monitor());
        let display = PhysicalDisplay::for_window(
            monitor.as_ref().map(winit::monitor::MonitorHandle::size),
            window.inner_size(),
            monitor.and_then(|m| m.refresh_rate_millihertz()),
        );
        if display.ready() && self.display.send_replace(display) != display {
            tracing::info!(monitor = ?self.display.borrow().size, "Viewer monitor in physical pixels");
        }
    }

    /// Records that the renderer started, or falls back if it did not.
    #[cfg_attr(
        not(any(target_os = "windows", target_os = "linux")),
        allow(clippy::unused_self, clippy::needless_pass_by_ref_mut)
    )]
    fn on_renderer_started(&mut self, result: Result<(), ViewerError>) {
        match result {
            Ok(()) =>
            {
                #[cfg(target_os = "windows")]
                if self.gpu_presenter {
                    if let Some(ref d3d) = self.gpu {
                        d3d.set_gpu_frames(true);
                    }
                }
            }
            Err(e) => {
                tracing::error!("Failed to start renderer: {e}");
                #[cfg(any(target_os = "windows", target_os = "linux"))]
                self.fall_back_to_soft_renderer(&e);
            }
        }
    }

    /// Handles a render or present failure.
    #[cfg_attr(
        not(any(target_os = "windows", target_os = "linux")),
        allow(clippy::unused_self, clippy::needless_pass_by_ref_mut)
    )]
    fn on_render_error(&mut self, e: &ViewerError) {
        tracing::error!("Error rendering frame: {e}");
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        self.fall_back_to_soft_renderer(e);
    }

    /// The codecs to offer the host, most preferred first.
    ///
    /// `--codec auto` on Windows and Linux leads with HEVC when this machine
    /// decodes it on the GPU through the decoder in use, and with H.264
    /// otherwise.
    fn offered_codecs(&self) -> Vec<String> {
        if self.config.codec_choice != crate::cli::CodecChoice::Auto {
            return self.config.codec_choice.codecs();
        }
        #[cfg(target_os = "windows")]
        {
            let hevc_in_hardware = self.config.decoder_backend == crate::cli::DecoderBackend::Mf
                && self
                    .gpu
                    .as_ref()
                    .is_some_and(crate::decode::MediaFoundationDecoder::hevc_decodes_in_hardware);
            tracing::info!(
                hevc_in_hardware,
                "{}",
                if hevc_in_hardware {
                    "HEVC decodes on the GPU; offering it first"
                } else {
                    "No hardware HEVC decode; offering H.264 first"
                }
            );
            crate::decode::codecs_for(hevc_in_hardware)
        }
        #[cfg(target_os = "linux")]
        {
            let hevc_in_hardware = self.config.config.viewer.hw_accel
                && crate::decode::FfmpegDecoder::hevc_decodes_in_hardware();
            tracing::info!(
                hevc_in_hardware,
                "{}",
                if hevc_in_hardware {
                    "HEVC decodes through VA-API; offering it first"
                } else {
                    "No VA-API HEVC decode; offering H.264 first"
                }
            );
            crate::decode::codecs_for(hevc_in_hardware)
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            crate::decode::preferred_codecs()
        }
    }

    /// Sets a custom graphics renderer implementation.
    #[must_use]
    pub fn with_renderer(mut self, renderer: Box<dyn Renderer>) -> Self {
        self.renderer = renderer;
        self
    }

    /// Sets a custom video decoder implementation.
    #[must_use]
    pub fn with_decoder(mut self, decoder: Box<dyn Decoder>) -> Self {
        self.decoder = decoder;
        self
    }

    /// Returns a reference to the shared [`AppState`].
    #[must_use]
    pub const fn state(&self) -> &AppState {
        &self.state
    }

    /// Returns a reference to the shared [`FrameQueue`].
    #[must_use]
    pub const fn frame_queue(&self) -> &Arc<FrameQueue> {
        &self.frame_queue
    }

    /// Runs the application main event loop.
    ///
    /// # Errors
    /// Returns [`ViewerError`] if event loop execution fails.
    ///
    /// # Panics
    /// Panics if the tokio runtime cannot be built (OS resource exhaustion).
    #[allow(clippy::too_many_lines)]
    pub fn run(mut self) -> Result<(), ViewerError> {
        init_platform()?;

        let event_loop = EventLoop::<WakeReason>::with_user_event()
            .build()
            .map_err(|e| ViewerError::Window(format!("Failed to create event loop: {e}")))?;
        let proxy = event_loop.create_proxy();

        if self.config.exit_with_parent {
            let quit = proxy.clone();
            std::thread::spawn(move || {
                use std::io::Read;
                // Nothing is ever written to this pipe. The read only returns
                // when the other end is gone.
                let mut sink = [0_u8; 64];
                let mut stdin = std::io::stdin().lock();
                while matches!(stdin.read(&mut sink), Ok(read) if read > 0) {}
                tracing::info!("Standard input closed; the parent is gone, closing the viewer");
                let _ = quit.send_event(WakeReason::Quit);
            });
        }

        // ----------------------------------------------------------------
        // Issue #102 & #109: Start platform mDNS browser, wire discovered hosts,
        // and connect QUIC Stream 0 + Datagram Receiver into FrameQueue & Renderer.
        // ----------------------------------------------------------------
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .enable_all()
            .build()
            .map_err(|e| ViewerError::Window(format!("Failed to create tokio runtime: {e}")))?;

        let discovery = self.discovery.clone();

        // An explicit --host wins outright: it is the path that works when the two
        // machines cannot see each other's multicast traffic. Otherwise browse mDNS,
        // and fall back to loopback only so a single-machine smoke test still works.
        let manual_host = self.config.manual_host;
        let by_code = self.config.host_code.is_some() || self.config.invite.is_some();
        rt.block_on(async {
            if by_code {
                tracing::info!("Connecting by host code; mDNS discovery is off");
                return;
            }
            if let Some(addr) = manual_host {
                if let Err(e) = discovery.add_manual(addr, "Command-line host") {
                    tracing::error!("Failed to register --host {addr}: {e}");
                } else {
                    tracing::info!(host_addr = %addr, "Using host address from --host");
                }
                return;
            }

            match discovery.start_platform_browse() {
                Ok(()) => {
                    tracing::info!(
                        "mDNS browser started — listening for _renderd._udp.local. services"
                    );
                }
                Err(e) => {
                    tracing::warn!(
                        "mDNS browser unavailable ({e}); falling back to loopback. \
                         Pass --host <address> to reach a host on another machine."
                    );
                    let addr: SocketAddr =
                        "127.0.0.1:4433".parse().expect("hardcoded addr is valid");
                    if let Err(e2) = discovery.add_manual(addr, "Loopback fallback") {
                        tracing::warn!("Loopback fallback also failed: {e2}");
                    }
                }
            }
        });

        // Watch for newly discovered hosts and keep the tray target current.
        let discovery_watch = self.discovery.clone();
        let tray_watch = self.tray.clone();
        rt.spawn(async move {
            let mut last_count = 0usize;
            loop {
                tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
                let snap = discovery_watch.snapshot();
                let count = snap.hosts.len();
                if count != last_count {
                    last_count = count;
                    if let Some(addr) = snap.primary_addr() {
                        tracing::info!(host_addr = %addr, "Discovery: primary host target updated");
                        tray_watch.set_host_address(addr);
                    }
                }
            }
        });

        // Connect to the host and pump video datagrams into the FrameQueue.
        let frame_queue = self.frame_queue.clone();
        let discovery_conn = self.discovery.clone();
        let state_conn = self.state.clone();
        // Kept on disk so a host that paired with this viewer (#139) still
        // knows it after a restart.
        let viewer_id = renderd_config::identity::load_or_create_id("viewer").unwrap_or_else(|e| {
            tracing::warn!("Could not keep a stable viewer id ({e}); using a new one for this run");
            uuid::Uuid::new_v4()
        });
        let credentials: Arc<dyn renderd_net::auth::ViewerAuthBackend> =
            Arc::new(crate::pairing::ViewerCredentials::new(
                viewer_id,
                renderd_keychain::platform_store().unwrap_or_else(|| {
                    tracing::warn!(
                        "No credential store on this platform: a host pairing lasts only until the viewer stops"
                    );
                    Arc::new(renderd_keychain::MockKeychain::new())
                }),
                self.config.pairing_pin.clone(),
            ));
        let offered_codecs = self.offered_codecs();
        let wanted_features = self.config.requested_features();
        let file_inbox = self.config.config.viewer.file_inbox_dir();
        let max_file_bytes = self.config.config.viewer.max_file_bytes;
        let initial_mtu = self.config.config.network.quic_mtu;
        let mut display_rx = self.display.subscribe();

        // Hand the app's decoder to the receive task rather than constructing a second
        // one there. Two decoders meant a whole extra hardware decode device was created
        // and initialized but never fed, and `with_decoder` had no effect on the pipeline.
        let mut decoder = std::mem::replace(&mut self.decoder, Box::new(NullDecoder::new()));
        let frame_proxy = proxy;
        let session_link = self.session_link.clone();
        let remote_route = self.config.remote_route();
        let invite = self.config.invite.clone();

        rt.spawn(async move {
            let control_client = ViewerControlClient::new(viewer_id)
                .with_auth(credentials)
                .with_features(wanted_features);
            let mut backoff = INITIAL_RECONNECT_BACKOFF;
            // One endpoint for every try: the reply code names its port.
            let invite_dialer = match invite {
                Some(invite) => match crate::remote::InviteDialer::start(&invite, initial_mtu).await {
                    Ok(dialer) => Some(dialer),
                    Err(e) => {
                        tracing::error!("Could not get ready to dial the connection code: {e}");
                        return;
                    }
                },
                None => None,
            };
            // Set after the first session on the local network: from then on
            // the viewer goes back to that host and no other.
            let mut watchdog: Option<ReconnectWatchdog> = None;
            loop {
                match &watchdog {
                    Some(watchdog) => wait_to_retry(watchdog, &discovery_conn).await,
                    None => tokio::time::sleep(INITIAL_RECONNECT_BACKOFF).await,
                }
                // Id of the host, when it is reached on the local network.
                let mut local_host = None;
                // The endpoint must outlive the connection it carries.
                let (conn, _client) = if let Some(dialer) = &invite_dialer {
                    state_conn.set_connection_state(crate::state::ConnectionState::Handshaking);
                    let _ = frame_proxy.send_event(WakeReason::ConnectionChanged);
                    match dialer.dial().await {
                        Ok((connection, path)) => {
                            tracing::info!(
                                %path,
                                peer = %connection.remote_address(),
                                "Reached the host by the {path} path"
                            );
                            backoff = INITIAL_RECONNECT_BACKOFF;
                            (connection, crate::remote::Endpoint::Shared(dialer.client()))
                        }
                        Err(e) => {
                            tracing::warn!("Could not reach the host from the connection code yet: {e}");
                            tokio::time::sleep(INVITE_RETRY).await;
                            continue;
                        }
                    }
                } else if let Some(route) = &remote_route {
                    state_conn.set_connection_state(crate::state::ConnectionState::Handshaking);
                    let _ = frame_proxy.send_event(WakeReason::ConnectionChanged);
                    tracing::info!(
                        server = %route.server,
                        code = %route.code,
                        "Looking for the host through the rendezvous server..."
                    );
                    match crate::remote::connect(route, initial_mtu).await {
                        Ok(remote) => {
                            tracing::info!(
                                path = %remote.path,
                                peer = %remote.connection.remote_address(),
                                "Reached the host by the {} path",
                                remote.path
                            );
                            (remote.connection, crate::remote::Endpoint::Owned(remote.client))
                        }
                        Err(e) => {
                            tracing::warn!("Could not reach the host through the rendezvous server: {e}");
                            backoff = (backoff * 2).min(MAX_RECONNECT_BACKOFF);
                            tokio::time::sleep(backoff).await;
                            continue;
                        }
                    }
                } else {
                    let hosts = discovery_conn.snapshot();
                    let target = watchdog.as_mut().map_or_else(
                        || {
                            let host = hosts.primary();
                            host.map(|r| (r.host_id, SocketAddr::new(r.addr, r.port)))
                        },
                        |watchdog| {
                            let addr = watchdog.next_addr(&hosts);
                            addr.map(|addr| (watchdog.host_id(), addr))
                        },
                    );
                    let Some((host_id, target_addr)) = target else {
                        backoff = INITIAL_RECONNECT_BACKOFF;
                        continue;
                    };
                    local_host = Some((host_id, target_addr));

                    // While reconnecting, the window keeps saying so.
                    if watchdog.is_none() {
                        state_conn.set_connection_state(crate::state::ConnectionState::Handshaking);
                    }
                    let _ = frame_proxy.send_event(WakeReason::ConnectionChanged);
                    tracing::info!(host_addr = %target_addr, "Connecting to discovered host...");

                    let tls_config = match renderd_net::ClientTlsConfig::with_insecure_skip_verify() {
                        Ok(cfg) => cfg,
                        Err(e) => {
                            tracing::warn!("Failed to create ClientTlsConfig: {e}");
                            continue;
                        }
                    };

                    let client = match renderd_net::QuicClient::bind_ephemeral() {
                        Ok(c) => c,
                        Err(e) => {
                            tracing::warn!("Failed to bind QuicClient: {e}");
                            continue;
                        }
                    };

                    // Start at the configured packet size rather than QUIC's 1200-byte
                    // minimum: until path MTU discovery catches up, every frame would
                    // otherwise go out in ~12% more packets.
                    let connect =
                        client.connect_with_mtu(target_addr, "renderd-host", tls_config, initial_mtu);
                    let connected = match &watchdog {
                        Some(watchdog) => {
                            tokio::time::timeout(watchdog.connect_timeout(), connect)
                                .await
                                .map_or_else(
                                    |_| Err("timed out".to_string()),
                                    |result| result.map_err(|e| e.to_string()),
                                )
                        }
                        None => connect.await.map_err(|e| e.to_string()),
                    };
                    let conn = match connected {
                        Ok(c) => c,
                        Err(e) => {
                            tracing::warn!("QUIC connection to {target_addr} failed: {e}");
                            if let Some(watchdog) = &mut watchdog {
                                watchdog.on_cached_ip_failed();
                            }
                            continue;
                        }
                    };
                    (conn, crate::remote::Endpoint::Owned(client))
                };

                // A dual-stack socket names an IPv4 host ::ffff:a.b.c.d.
                let peer = {
                    let addr = conn.remote_address();
                    std::net::SocketAddr::new(addr.ip().to_canonical(), addr.port())
                };
                tracing::info!(%peer, "QUIC connection established with host");

                // The network task can start before winit creates the window.
                // Never advertise the configured initial window size as the panel.
                let Ok(monitor) = display_rx.wait_for(PhysicalDisplay::ready).await.map(|value| *value) else {
                    return;
                };
                let display = monitor.info();

                // A host (or something posing as one) that stops answering
                // must not stall the reconnect loop.
                let negotiated = tokio::time::timeout(
                    HANDSHAKE_TIMEOUT,
                    control_client.negotiate(&conn, display, offered_codecs.clone(), 50_000, true),
                )
                .await
                .unwrap_or_else(|_| {
                    Err(crate::error::ViewerError::Network(
                        "the host did not finish the handshake in time".to_string(),
                    ))
                });
                match negotiated {
                    Ok((_hello, session_config, mut send_stream, recv_stream)) => {
                        watchdog = local_host.map(|(id, addr)| ReconnectWatchdog::new(id, addr));
                        tracing::info!(
                            codec = %session_config.selected_codec,
                            width = session_config.width,
                            height = session_config.height,
                            fps = session_config.frame_rate,
                            "Stream 0 handshake completed with host"
                        );

                        // Input goes to the host only when it said it will act
                        // on it. The events ride Stream 0 in order with the rest
                        // of the control traffic.
                        let (input_sink, mut input_source) = if session_config.input_enabled {
                            let (sink, source) = input_channel();
                            (Some(sink), Some(source))
                        } else {
                            (None, None)
                        };

                        // What the host sends on Stream 0 from here on.
                        // Clipboard and file results are dropped unless the
                        // host turned their feature on for this session. A
                        // feature this viewer did not ask for stays off, even
                        // if the host says it is on.
                        let features =
                            renderd_proto::SessionFeatures::from_config(&session_config)
                                .both(wanted_features);
                        if features != renderd_proto::SessionFeatures::default() {
                            tracing::info!(
                                clipboard = features.clipboard,
                                files = features.files,
                                audio = features.audio,
                                "Optional features on for this session"
                            );
                        }
                        // Other tasks and threads queue Stream 0 messages
                        // (clipboard updates, file results) here; the writer
                        // task below sends them in order.
                        let (control_tx, mut control_rx) =
                            tokio::sync::mpsc::channel::<renderd_proto::Envelope>(CONTROL_QUEUE);
                        let file_drops = crate::network::files::start_file_transfer(
                            &conn,
                            features,
                            file_inbox.clone(),
                            max_file_bytes,
                            &control_tx,
                        );
                        session_link.set(SessionInput {
                            sink: input_sink,
                            picture: Some((session_config.width, session_config.height)),
                            files: file_drops,
                        });
                        let _ = frame_proxy.send_event(WakeReason::InputChanged);
                        // The viewer has no byte limit of its own: it sends
                        // and takes what fits in one control message.
                        let clipboard = if features.clipboard {
                            renderd_clipboard::ClipboardSync::start(u64::MAX, control_tx)
                        } else {
                            drop(control_tx);
                            None
                        };
                        // Aborted when the session ends, which also stops
                        // the clipboard sync it owns.
                        let control_reader = tokio::spawn(
                            crate::network::control::run_host_control_reader(
                                recv_stream,
                                features,
                                clipboard,
                            ),
                        );

                        let (loss_tx, mut loss_rx) =
                            tokio::sync::mpsc::channel::<crate::network::RecoverySignal>(256);

                        let refresh = display_rx.clone();
                        // VsyncReporter & FeedbackExporter task (#110, #111).
                        tokio::spawn(async move {
                            use renderd_net::framing::send_control;
                            use renderd_proto::generated::renderd::{envelope::Payload, Envelope};
                            const KF_DEBOUNCE: std::time::Duration =
                                std::time::Duration::from_millis(500);

                            let mut vsync_reporter = crate::clock_sync::VsyncReporter::new();
                            let mut feedback_exporter = crate::abr::FeedbackExporter::new();
                            // The host now throttles its own capture reconfiguration, so
                            // there is no reason to shout vsync reports at it 60 times a
                            // second; a report every ~100 ms is plenty for phase tracking
                            // and keeps the control stream almost silent.
                            let mut interval = tokio::time::interval(
                                tokio::time::Duration::from_millis(100),
                            );
                            let mut last_kf_req = std::time::Instant::now()
                                .checked_sub(std::time::Duration::from_secs(5))
                                .unwrap_or_else(std::time::Instant::now);

                            loop {
                                tokio::select! {
                                    _ = interval.tick() => {
                                        vsync_reporter.set_refresh_rate_millihertz(refresh.borrow().millihertz);
                                        let report = vsync_reporter.create_vsync_report();
                                        let env = Envelope {
                                            payload: Some(Payload::VsyncReport(report)),
                                        };
                                        if send_control(&mut send_stream, &env).await.is_err() {
                                            break;
                                        }

                                        if let Some(reactive) =
                                            feedback_exporter.maybe_export_reactive()
                                        {
                                            let env = Envelope {
                                                payload: Some(Payload::ReactiveStats(reactive)),
                                            };
                                            if send_control(&mut send_stream, &env).await.is_err() {
                                                break;
                                            }
                                        }

                                        if let Some(periodic) =
                                            feedback_exporter.maybe_export_periodic()
                                        {
                                            let env = Envelope {
                                                payload: Some(Payload::PeriodicStats(periodic)),
                                            };
                                            if send_control(&mut send_stream, &env).await.is_err() {
                                                break;
                                            }
                                        }
                                    }
                                    event = next_input(&mut input_source) => {
                                        let Some(event) = event else {
                                            // The UI thread let go of the sink.
                                            input_source = None;
                                            continue;
                                        };
                                        let env = Envelope {
                                            payload: Some(Payload::Input(event)),
                                        };
                                        if send_control(&mut send_stream, &env).await.is_err() {
                                            break;
                                        }
                                    }
                                    Some(env) = control_rx.recv() => {
                                        match send_control(&mut send_stream, &env).await {
                                            Ok(()) => {}
                                            Err(renderd_net::NetError::Framing(e)) => {
                                                tracing::warn!("Dropping a control message that cannot be sent: {e}");
                                            }
                                            Err(_) => break,
                                        }
                                    }
                                    Some(signal) = loss_rx.recv() => {
                                        use crate::network::RecoverySignal;
                                        // Only genuine network loss should ever count
                                        // toward the loss rate. A decode backlog is a
                                        // local, CPU-bound event — it still wants a fresh
                                        // keyframe to resync on, but reporting it as loss
                                        // would crush quality under motion for a problem
                                        // more bitrate can't fix.
                                        match signal {
                                            RecoverySignal::FrameArrived { pts_ns, bytes, arrival } => {
                                                feedback_exporter.record_arrival(pts_ns, bytes, arrival);
                                            }
                                            RecoverySignal::FrameDecoded { frame_id, decode_duration } => {
                                                feedback_exporter.record_frame(
                                                    frame_id,
                                                    decode_duration,
                                                    std::time::Duration::ZERO,
                                                );
                                            }
                                            RecoverySignal::FragmentLoss(count) => {
                                                feedback_exporter.record_frame_loss(count.max(1));
                                            }
                                            // Sent the moment the loss is seen: every
                                            // millisecond here is a millisecond the frames
                                            // behind the lost one wait.
                                            RecoverySignal::Nack(requests) => {
                                                // Split so no message passes the
                                                // control stream's size cap.
                                                let mut sent = true;
                                                for nack in crate::network::nack::pack_nacks(requests) {
                                                    let env = Envelope { payload: Some(Payload::Nack(nack)) };
                                                    if send_control(&mut send_stream, &env).await.is_err() {
                                                        sent = false;
                                                        break;
                                                    }
                                                }
                                                if !sent {
                                                    break;
                                                }
                                            }
                                            RecoverySignal::KeyframeNeeded | RecoverySignal::DecodeBacklog => {
                                                if last_kf_req.elapsed() >= KF_DEBOUNCE {
                                                    last_kf_req = std::time::Instant::now();
                                                    let kf_req = feedback_exporter.create_keyframe_request();
                                                    let env = Envelope {
                                                        payload: Some(Payload::KeyframeRequest(kf_req)),
                                                    };
                                                    if send_control(&mut send_stream, &env).await.is_err() {
                                                        break;
                                                    }
                                                    tracing::info!(
                                                        "Sent KeyframeRequest over Stream 0: a reference frame could not be recovered"
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        });

                        backoff = INITIAL_RECONNECT_BACKOFF;
                        state_conn.set_connection_state(crate::state::ConnectionState::Connected);
                        let _ = frame_proxy.send_event(WakeReason::ConnectionChanged);

                        // Closing the connection ends the receive loop below.
                        let watched = conn.clone();
                        tokio::spawn(async move { renderd_net::closed_or_silent(&watched).await });

                        let mut receiver = DatagramReceiver::new();

                        // The host's audio, only when it turned audio on for
                        // this session and this viewer asked for it. Opening
                        // the device can block briefly. Without a device the
                        // session goes on silent.
                        let format = if features.audio {
                            crate::audio::StreamFormat::for_session(&session_config)
                        } else {
                            Ok(None)
                        };
                        let audio = match format {
                            Ok(Some(format)) => {
                                let feed = crate::audio::AudioFeed::new(format);
                                tokio::task::block_in_place(|| {
                                    crate::audio::AudioPlayback::start(format, feed.clone())
                                })
                                .map(|playback| (feed, playback))
                            }
                            Ok(None) => None,
                            Err(e) => {
                                tracing::warn!("Host audio not played: {e}");
                                None
                            }
                        };
                        receiver.set_audio_feed(audio.as_ref().map(|(feed, _)| feed.clone()));

                        if let Err(e) = decoder.reset() {
                            tracing::warn!("Decoder reset error: {e}");
                        }
                        if let Err(e) = decoder.initialize(
                            &session_config.selected_codec,
                            session_config.width,
                            session_config.height,
                        ) {
                            tracing::warn!("Decoder initialization error: {e}");
                        }

                        let wake_proxy = frame_proxy.clone();
                        let on_frame = move || {
                            let _ = wake_proxy.send_event(WakeReason::Frame);
                        };
                        if let Err(e) = receiver
                            .run_receive_loop_with_wake(
                                &conn,
                                decoder.as_mut(),
                                &frame_queue,
                                Some(loss_tx),
                                &on_frame,
                            )
                            .await
                        {
                            tracing::warn!("Datagram receiver loop ended: {e}");
                        }

                        if let Some((feed, playback)) = audio {
                            tokio::task::block_in_place(|| drop(playback));
                            let stats = feed.stats();
                            tracing::debug!(
                                stored = stats.stored,
                                missing = stats.missing,
                                late = stats.late,
                                overflow = stats.overflow,
                                underruns = stats.underruns,
                                resets = stats.resets,
                                malformed = receiver.dropped_audio(),
                                "Host audio stopped"
                            );
                        }

                        tracing::info!(
                            peer = %conn.remote_address(),
                            "Host stream ended — clearing stale frames and re-discovering"
                        );
                        frame_queue.clear();
                        control_reader.abort();
                        // Input stops with the session: the UI thread sends a
                        // last ReleaseAll, shows the cursor, and drops the sink.
                        session_link.set(SessionInput::default());
                        let _ = frame_proxy.send_event(WakeReason::InputChanged);
                        state_conn
                            .set_connection_state(crate::state::ConnectionState::Reconnecting);
                        if let Some(watchdog) = &mut watchdog {
                            watchdog.on_disconnect();
                        }
                        let _ = frame_proxy.send_event(WakeReason::ConnectionChanged);
                    }
                    Err(e) => {
                        tracing::warn!("Stream 0 negotiation failed: {e}");
                        if let Some(watchdog) = &mut watchdog {
                            watchdog.on_cached_ip_failed();
                        }
                    }
                }

                if watchdog.is_none() {
                    backoff = (backoff * 2).min(MAX_RECONNECT_BACKOFF);
                    tokio::time::sleep(backoff).await;
                }
            }
        });

        event_loop
            .run_app(&mut self)
            .map_err(|e| ViewerError::Window(format!("Event loop failure: {e}")))?;

        rt.shutdown_background();
        Ok(())
    }

    /// Takes up the input state the network task published.
    fn sync_session_input(&mut self) {
        let session = self.session_link.get();
        if let Some((width, height)) = session.picture {
            // Until a frame is decoded the session size places the picture;
            // precise scroll is always measured in it.
            self.input.set_session_size(width, height);
            self.input.set_picture_size(width, height);
        }
        self.input.attach(session.sink);
        self.file_drops = session.files;
        self.update_cursor();
    }

    /// Sends a file dropped on the window to the host, if file transfer is
    /// on for the session. Folders and files over `viewer.max_file_bytes`
    /// are refused here, before anything is sent.
    fn on_dropped_file(&self, path: &std::path::Path) {
        let max = self.config.config.viewer.max_file_bytes;
        match crate::network::files::queue_dropped_file(self.file_drops.as_ref(), path, max) {
            Ok(bytes) => {
                tracing::info!(path = %path.display(), bytes, "Sending a dropped file to the host");
            }
            Err(e) => tracing::warn!(path = %path.display(), "Dropped file not sent: {e}"),
        }
    }

    /// Hides the local cursor while it is over the picture and input goes to
    /// the host, which draws its own cursor into the video; shows it
    /// everywhere else.
    fn update_cursor(&mut self) {
        let hide = self.input.wants_cursor_hidden();
        if hide == self.cursor_hidden {
            return;
        }
        if let Some(ref ws) = self.window_system {
            ws.window().set_cursor_visible(!hide);
            self.cursor_hidden = hide;
        }
    }

    /// Stops the session, releases the renderer and ends the event loop.
    fn shut_down(&mut self, event_loop: &ActiveEventLoop) {
        // Let go of anything held on the host before the session ends.
        self.input.attach(None);
        self.state.stop();
        if let Err(e) = self.renderer.shutdown() {
            tracing::warn!("Error shutting down renderer: {e}");
        }
        event_loop.exit();
    }

    /// Pops the freshest decoded frame and presents it, dropping any stale backlog.
    fn present_next_frame(&mut self) {
        static PRESENTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        static WINDOW_PRESENTED: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        static WINDOW_START: std::sync::Mutex<Option<std::time::Instant>> =
            std::sync::Mutex::new(None);

        let (Some(frame), _stale) = self.frame_queue.pop_latest() else {
            // No new picture will come to carry the overlay, so a redraw has
            // to show the old one.
            if self.overlay.is_visible() {
                self.show_last_frame_again();
            }
            return;
        };

        // The first picture is what brings the window up.
        if let Some(ws) = &mut self.window_system {
            ws.reveal();
        }

        // The decoded size is the picture on screen. It follows a host
        // StreamReconfigure, which changes the encoded size mid-session.
        self.input.set_picture_size(frame.width, frame.height);

        let render_start = std::time::Instant::now();
        if let Err(e) = self
            .renderer
            .render_frame(&frame)
            .and_then(|()| self.renderer.present())
        {
            self.on_render_error(&e);
            return;
        }
        if let Some(latency) = crate::latency::get() {
            latency.presented(frame.frame_id);
        }
        let count = PRESENTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        WINDOW_PRESENTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut guard) = WINDOW_START.lock() {
            let start = guard.get_or_insert_with(std::time::Instant::now);
            let elapsed = start.elapsed();
            if elapsed >= std::time::Duration::from_secs(5) {
                let window = WINDOW_PRESENTED.swap(0, std::sync::atomic::Ordering::Relaxed);
                #[allow(clippy::cast_precision_loss)]
                let fps = window as f64 / elapsed.as_secs_f64();
                tracing::info!(
                    present_fps = format!("{fps:.1}"),
                    total_presented = count,
                    stale_dropped = self.frame_queue.stale_dropped(),
                    last_frame_id = frame.frame_id,
                    decode_ms = format!("{:.2}", frame.decode_duration.as_secs_f64() * 1000.0),
                    render_ms = format!("{:.2}", render_start.elapsed().as_secs_f64() * 1000.0),
                    "VIEWER METRICS: presentation"
                );
                *guard = Some(std::time::Instant::now());
            }
        }
        self.last_frame = Some(frame);
    }

    /// Draws the newest picture once more, to add or remove the overlay.
    fn show_last_frame_again(&mut self) {
        let Some(frame) = self.last_frame.take() else {
            return;
        };
        match self
            .renderer
            .render_frame(&frame)
            .and_then(|()| self.renderer.present())
        {
            Ok(()) => self.last_frame = Some(frame),
            Err(e) => self.on_render_error(&e),
        }
    }
}

impl ApplicationHandler<WakeReason> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window_system.is_some() {
            return;
        }
        tracing::info!("Initializing viewer window and renderer...");
        match WindowSystem::new(
            event_loop,
            &self.config.window_title,
            self.config.window_width,
            self.config.window_height,
            self.config.fullscreen,
        ) {
            Ok(ws) => {
                let viewport = ws.viewport_size();
                let window = ws.window().clone();
                self.window_system = Some(ws);
                self.input.set_window_size(viewport.width, viewport.height);
                self.update_display();
                let started = self
                    .renderer
                    .attach_window(window)
                    .and_then(|()| self.renderer.initialize(viewport));
                if started.is_ok() {
                    tracing::info!(
                        width = viewport.width,
                        height = viewport.height,
                        "Renderer initialized successfully"
                    );
                }
                self.on_renderer_started(started);
            }
            Err(e) => {
                tracing::error!("Failed to create window system: {e}");
                event_loop.exit();
            }
        }
    }

    /// Sleep until something actually happens. A decoded frame, an OS window event,
    /// or a reconnect all wake the loop. The one exception is a coalesced pointer
    /// move still waiting to go to the host: the loop then wakes again after
    /// [`POINTER_TICK`] to send it, and goes back to plain waiting once it is out.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = std::time::Instant::now();
        self.input.tick(now);
        self.update_cursor();
        if self.input.has_pending_move() {
            event_loop.set_control_flow(ControlFlow::WaitUntil(now + POINTER_TICK));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: WakeReason) {
        match event {
            // Present right here rather than through `request_redraw`. On
            // Windows a redraw request becomes a WM_PAINT, the lowest-priority
            // message there is: it is only delivered once the queue is
            // otherwise empty, so every frame waited behind whatever input the
            // window was handling.
            WakeReason::Frame if self.window_system.is_some() => self.present_next_frame(),
            WakeReason::Frame => {}
            WakeReason::ConnectionChanged => {
                let state = self.state.connection_state();
                tracing::debug!(?state, "connection state changed");
                if let Some(ref ws) = self.window_system {
                    let was_up = self.overlay.is_visible();
                    self.overlay.update_from_state(state);
                    let title = &self.config.window_title;
                    if self.overlay.is_visible() {
                        ws.window()
                            .set_title(&format!("{title} - {}", crate::ui::overlay::RECONNECTING));
                    } else {
                        ws.window().set_title(title);
                    }
                    if self.overlay.is_visible() != was_up {
                        tracing::info!(
                            visible = self.overlay.is_visible(),
                            "Reconnecting message changed"
                        );
                        let picture = self.overlay.picture(ws.window().scale_factor());
                        self.renderer.set_overlay(picture);
                        self.show_last_frame_again();
                    }
                    if let Some(ref ws) = self.window_system {
                        ws.window().request_redraw();
                    }
                }
            }
            WakeReason::InputChanged => self.sync_session_input(),
            WakeReason::Quit => self.shut_down(event_loop),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if self
            .input
            .handle_window_event(&event, std::time::Instant::now())
        {
            self.shut_down(event_loop);
            return;
        }
        self.update_cursor();
        match event {
            WindowEvent::CloseRequested => {
                tracing::info!("Close requested by user; shutting down viewer app");
                self.shut_down(event_loop);
            }
            WindowEvent::Resized(size) => {
                let viewport = ViewportSize {
                    width: size.width,
                    height: size.height,
                };
                if let Err(e) = self.renderer.resize(viewport) {
                    tracing::error!("Error resizing renderer: {e}");
                }
                self.input.set_window_size(size.width, size.height);
                self.update_display();
                if let Some(ref ws) = self.window_system {
                    ws.window().request_redraw();
                }
            }
            WindowEvent::DroppedFile(path) => self.on_dropped_file(&path),
            WindowEvent::RedrawRequested if self.window_system.is_some() => {
                self.present_next_frame();
            }
            WindowEvent::Moved(_) | WindowEvent::ScaleFactorChanged { .. } => self.update_display(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_uses_physical_monitor_pixels_even_in_a_small_window() {
        let window = PhysicalSize::new(1280, 800);
        let retina = PhysicalSize::new(3024, 1964);
        let display = PhysicalDisplay::for_window(Some(retina), window, Some(120_000)).info();
        assert_eq!((display.width, display.height), (3024, 1964));
        assert!((display.refresh_rate - 120.0).abs() < f32::EPSILON);
        let fallback = PhysicalDisplay::for_window(None, window, None).info();
        assert_eq!((fallback.width, fallback.height), (1280, 800));
        assert!(!PhysicalDisplay::default().ready());
    }
}
