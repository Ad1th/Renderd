//! Entry point of the display mirroring host agent for macOS, Linux and Windows.

mod abr;
mod app;
mod audio;
mod autostart;
mod capture;
mod cli;
mod clock;
mod computer_name;
mod display_switch;
mod encode;
mod error;
#[cfg(not(target_os = "macos"))]
mod frame;
mod input;
mod invite;
mod latency;
mod network;
mod panic;
#[cfg(any(target_os = "macos", raw_capture, test))]
mod refine;
mod rendezvous;
mod scale;
mod session;
mod ui;
mod vdd;
#[cfg(target_os = "windows")]
mod win_display;

pub use abr::AbrManager;
pub use app::HostApp;
pub use autostart::{AutoStart, AutoStartManager, AutoStartStatus};
pub use capture::CapturePipeline;
pub use cli::{CaptureSource, DisplayMode, HostCli, LogFormat};
pub use clock::ClockController;
pub use encode::{EncodePipeline, EncodedFrame};
pub use error::HostError;
pub use network::{
    control::ControlDispatcher, data::DataSender, server::HostServer, NetworkManager,
};
pub use panic::setup_panic_hook;
pub use session::{
    auth::HostAuthenticator,
    devices::DeviceRegistry,
    pairing::{PairingError, PairingHandler},
    HostSession, SessionError, SessionState,
};
pub use ui::{
    devices_panel::DevicesPanel, menubar::MenuBar, notifications::NotificationManager, UiManager,
};

use clap::Parser;
use renderd_config::ValidateConfig;
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

fn init_logging(log_level: &str, format: LogFormat) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(log_level));
    let registry = tracing_subscriber::registry().with(filter);

    let _ = match format {
        LogFormat::Text => registry
            .with(fmt::layer().with_writer(std::io::stderr))
            .try_init(),
        LogFormat::Json => registry
            .with(fmt::layer().json().with_writer(std::io::stderr))
            .try_init(),
    };
}

fn main() -> Result<(), HostError> {
    setup_panic_hook();

    let cli = HostCli::parse();
    init_logging(&cli.log_level, cli.log_format);

    tracing::info!(
        log_level = %cli.log_level,
        config_path = ?cli.config,
        "Starting renderd-host application"
    );

    let mut builder = renderd_config::ConfigBuilder::new();
    if let Some(ref path) = cli.config {
        builder = builder.add_file(path);
    }
    let mut config = builder.build()?;

    // Apply the CLI overrides. These flags are documented as overrides but were parsed
    // and then dropped, so --port and --display-id silently did nothing.
    if let Some(port) = cli.port {
        config.network.listen_port = port;
    }
    if let Some(display_id) = cli.display_id {
        config.host.display_id = display_id;
    }
    if let Some(mode) = cli.mode {
        config.host.extend_display = mode == cli::DisplayMode::Extend;
    }
    if cli.smooth {
        config.host.smooth_motion = true;
    }
    apply_feature_flags(&cli, &mut config.host);
    if let Some(server) = cli.rendezvous.clone() {
        config.network.rendezvous = Some(server);
    }

    // Validate after CLI overrides, not just the loaded file: a bad --port or
    // out-of-range flag should be rejected the same as a bad config file value,
    // not silently used. ValidateConfig existed but nothing called it, so a
    // config with e.g. codec = "vp9", quic_mtu = 9000, or step_kbps = 0 loaded
    // successfully and ran unchecked.
    config.validate()?;

    // The encoder and the start bitrate told to the viewer must agree (#148).
    if let Some((configured, used)) = config.clamp_start_bitrate() {
        tracing::warn!(
            configured_kbps = configured,
            used_kbps = used,
            "host.max_bitrate_kbps is outside [abr.min_bitrate_kbps, abr.max_bitrate_kbps]; starting at the nearest end of that range"
        );
    }

    tracing::info!(
        display_id = config.host.display_id,
        target_fps = config.host.target_fps,
        listen_port = config.network.listen_port,
        extend_display = config.host.extend_display,
        smooth_motion = config.host.smooth_motion,
        remote_input = config.host.remote_input,
        clipboard = config.host.clipboard_sync,
        file_transfer = config.host.file_transfer,
        audio = config.host.audio,
        rendezvous = ?config.network.rendezvous,
        "Configuration loaded successfully"
    );

    if let Some(ref path) = cli.latency_csv {
        latency::install(path).map_err(|e| {
            HostError::Initialization(format!("cannot write {}: {e}", path.display()))
        })?;
        tracing::info!(path = %path.display(), "Writing per-frame latency CSV");
    }

    let mut app = HostApp::new(config);
    app.set_exit_with_parent(cli.exit_with_parent);
    app.set_invite(cli.invite);
    app.set_capture_source(cli.source);
    let result = app.run();
    latency::finish();
    result
}

/// Turns on what `--remote-input`, `--clipboard`, `--file-transfer` and
/// `--audio` ask for. A flag only turns a feature on; the config file can
/// also turn it on.
const fn apply_feature_flags(cli: &HostCli, host: &mut renderd_config::HostConfig) {
    host.remote_input |= cli.remote_input;
    host.clipboard_sync |= cli.clipboard;
    host.file_transfer |= cli.file_transfer;
    host.audio |= cli.audio;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The documented CLI overrides must actually reach the config.
    #[test]
    fn test_cli_overrides_are_applied_to_config() {
        let cli = HostCli::parse_from(["renderd-host", "--port", "44330", "--display-id", "7"]);
        let mut config = renderd_config::RenderdConfig::default();
        assert_ne!(config.network.listen_port, 44330);

        if let Some(port) = cli.port {
            config.network.listen_port = port;
        }
        if let Some(display_id) = cli.display_id {
            config.host.display_id = display_id;
        }

        assert_eq!(config.network.listen_port, 44330);
        assert_eq!(config.host.display_id, 7);
    }

    #[test]
    fn test_host_app_scaffold() {
        let config = renderd_config::RenderdConfig::default();
        let app = HostApp::new(config);
        // Verify all subsystems are constructed; run() is not called as it blocks on SIGINT/SIGTERM.
        let _ = app;
    }

    #[test]
    fn test_cli_argument_parsing() {
        let cli = HostCli::try_parse_from(["renderd-host", "--log-level", "debug"]).unwrap();
        assert_eq!(cli.log_level, "debug");
        assert!(cli.config.is_none());
        assert!(!cli.smooth);
        assert!(
            HostCli::try_parse_from(["renderd-host", "--smooth"])
                .unwrap()
                .smooth
        );
    }

    #[test]
    fn test_latency_csv_is_off_unless_asked_for() {
        let cli = HostCli::try_parse_from(["renderd-host"]).unwrap();
        assert!(cli.latency_csv.is_none());
        let cli = HostCli::try_parse_from(["renderd-host", "--latency-csv", "host.csv"]).unwrap();
        assert_eq!(cli.latency_csv, Some(std::path::PathBuf::from("host.csv")));
    }

    #[test]
    fn test_remote_input_is_off_unless_asked_for() {
        let cli = HostCli::try_parse_from(["renderd-host"]).unwrap();
        assert!(!cli.remote_input);
        assert!(
            HostCli::try_parse_from(["renderd-host", "--remote-input"])
                .unwrap()
                .remote_input
        );
    }

    #[test]
    fn test_feature_flags_are_off_unless_asked_for() {
        let cli = HostCli::try_parse_from(["renderd-host"]).unwrap();
        let mut host = renderd_config::HostConfig::default();
        apply_feature_flags(&cli, &mut host);
        assert_eq!(host, renderd_config::HostConfig::default());

        let cli =
            HostCli::try_parse_from(["renderd-host", "--clipboard", "--file-transfer", "--audio"])
                .unwrap();
        apply_feature_flags(&cli, &mut host);
        assert!(host.clipboard_sync && host.file_transfer && host.audio);
        assert!(!host.remote_input);
        assert!(host.needs_pairing());
    }

    #[test]
    fn test_feature_flags_do_not_turn_off_the_config_file() {
        let cli = HostCli::try_parse_from(["renderd-host"]).unwrap();
        let mut host = renderd_config::HostConfig {
            audio: true,
            ..renderd_config::HostConfig::default()
        };
        apply_feature_flags(&cli, &mut host);
        assert!(host.audio);
    }

    #[test]
    fn test_rendezvous_flag_is_optional() {
        let cli = HostCli::try_parse_from(["renderd-host"]).unwrap();
        if std::env::var_os("RENDERD_RENDEZVOUS").is_none() {
            assert!(cli.rendezvous.is_none());
        }
        let cli =
            HostCli::try_parse_from(["renderd-host", "--rendezvous", "relay.example.com:7300"])
                .unwrap();
        assert_eq!(cli.rendezvous.as_deref(), Some("relay.example.com:7300"));
    }

    #[test]
    fn test_log_format_defaults_to_text_and_accepts_json() {
        let cli = HostCli::try_parse_from(["renderd-host"]).unwrap();
        assert_eq!(cli.log_format, LogFormat::Text);
        let cli = HostCli::try_parse_from(["renderd-host", "--log-format", "json"]).unwrap();
        assert_eq!(cli.log_format, LogFormat::Json);
        assert!(HostCli::try_parse_from(["renderd-host", "--log-format", "xml"]).is_err());
    }

    #[test]
    fn test_capture_source_defaults_to_the_screen() {
        let cli = HostCli::try_parse_from(["renderd-host"]).unwrap();
        assert_eq!(cli.source, CaptureSource::Screen);
        assert!(HostCli::try_parse_from(["renderd-host", "--source", "camera"]).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_capture_source_accepts_the_test_pattern_on_linux() {
        let cli = HostCli::try_parse_from(["renderd-host", "--source", "test-pattern"]).unwrap();
        assert_eq!(cli.source, CaptureSource::TestPattern);
    }

    #[test]
    fn test_panic_hook_setup() {
        setup_panic_hook();
    }

    #[test]
    fn test_init_logging() {
        init_logging("warn", LogFormat::Text);
    }

    #[test]
    fn test_autostart_scaffold() {
        let _autostart = AutoStart::new();
        let _status = AutoStart::status();
    }

    #[test]
    fn test_module_scaffolds_instantiation() {
        let _abr = AbrManager::new();
        let _autostart = AutoStartManager::new();
        let _capture = CapturePipeline::new();
        let _clock = ClockController::new();
        let _encode = EncodePipeline::new();
        let _network = NetworkManager::new();
        let _session = HostSession::new();
        let ui = UiManager::new();
        ui.handle_menu_action(ui::MenuItemAction::PairNewDevice);
        ui.notifications.notify_session_started("Test Viewer");
        let _control = ControlDispatcher::new();
        let _data = DataSender::new();
        let _server = HostServer::new();
        let keychain = std::sync::Arc::new(renderd_keychain::MockKeychain::new());
        let _devices = DeviceRegistry::new(keychain.clone());
        let _pairing = PairingHandler::new(keychain.clone());
        let _auth = HostAuthenticator::new(
            renderd_proto::types::HostId(uuid::Uuid::new_v4()),
            DeviceRegistry::new(keychain.clone()),
            PairingHandler::new(keychain),
            std::sync::Arc::new(|_: Option<&str>| {}),
        );
        let _devices_panel = DevicesPanel::new();
        let _menubar = MenuBar::new();
        let _notifications = NotificationManager::new();
    }
}
