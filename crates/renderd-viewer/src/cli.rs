//! Command-line argument parser for `renderd-viewer`.

use clap::Parser;
use std::net::SocketAddr;

/// Default UDP port the host listens on.
pub const DEFAULT_HOST_PORT: u16 = 4433;

/// Windows viewer display client.
// Each bool is an on/off command-line flag.
#[allow(clippy::struct_excessive_bools)]
#[derive(Parser, Debug, Clone, PartialEq, Eq)]
#[command(name = "renderd-viewer", author, version, about)]
pub struct ViewerCli {
    /// Host address to connect to, e.g. `192.168.1.42` or `192.168.1.42:4433`.
    ///
    /// Skips mDNS discovery entirely. Use this whenever the two machines cannot
    /// see each other's multicast traffic — a different subnet, a VPN, or a
    /// firewall that blocks mDNS will all prevent automatic discovery.
    #[arg(short = 'H', long, value_name = "ADDR")]
    pub host: Option<String>,

    /// Logging level (trace, debug, info, warn, error).
    #[arg(short, long, default_value = "info")]
    pub log_level: String,

    /// How log lines are written: `text` for people, `json` for programs.
    ///
    /// `json` writes one object per line with the message and its fields, which
    /// is what the desktop app reads to follow the viewer's state.
    #[arg(long, value_name = "FORMAT", default_value = "text")]
    pub log_format: LogFormat,

    /// Start in borderless fullscreen.
    #[arg(short, long)]
    pub fullscreen: bool,

    /// Initial window width in physical pixels.
    #[arg(long)]
    pub width: Option<u32>,

    /// Initial window height in physical pixels.
    #[arg(long)]
    pub height: Option<u32>,

    /// Force a codec instead of using this platform's preference order.
    ///
    /// `auto` (default) offers HEVC first where the GPU decodes it (on Windows,
    /// that also needs the HEVC Video Extensions), and H.264 first otherwise.
    /// Pin this when one codec misbehaves on a particular machine.
    #[arg(long, value_name = "CODEC", default_value = "auto")]
    pub codec: CodecChoice,

    /// Video decoder backend to use on Windows.
    ///
    /// `mf` (default) uses a Media Foundation decoder MFT, which parses the bitstream
    /// itself. `d3d12` uses the `ID3D12VideoDecoder` path, which needs DXVA picture
    /// parameters this build does not yet supply — it is kept only for development.
    #[arg(long, value_name = "BACKEND", default_value = "mf")]
    pub decoder: DecoderBackend,

    /// How decoded frames reach the screen on Windows.
    ///
    /// `auto` (default) presents on the GPU through a D3D11 flip-model swap chain
    /// whenever a D3D11 device is available, falling back to `soft` if it fails.
    /// `soft` forces the CPU renderer.
    #[arg(long, value_name = "RENDERER", default_value = "auto")]
    pub renderer: RendererChoice,

    /// Close when standard input closes.
    ///
    /// The desktop app starts the viewer with a pipe on standard input and
    /// holds the other end. If the app goes away for any reason the pipe
    /// closes, and the viewer closes with it.
    #[arg(long)]
    pub exit_with_parent: bool,

    /// Rendezvous server, as `host:port`, used with `--code` to reach a host
    /// on another network. Same as `network.rendezvous` in the config file.
    #[arg(long, value_name = "HOST:PORT", env = "RENDERD_RENDEZVOUS")]
    pub rendezvous: Option<String>,

    /// The code a host shows when it uses a rendezvous server, e.g.
    /// `ABCD-EFGH`. Case and dashes do not matter. Skips discovery.
    #[arg(
        long,
        value_name = "CODE",
        env = "RENDERD_CODE",
        conflicts_with = "host"
    )]
    pub code: Option<String>,

    /// A connection code from a host on another network (it starts with
    /// `RD`). No server is needed: the viewer dials every address in the
    /// code and prints a reply code to send back to the host if both are
    /// behind NAT. Skips discovery.
    #[arg(
        long,
        value_name = "CODE",
        env = "RENDERD_INVITE",
        conflicts_with_all = ["host", "code"]
    )]
    pub invite: Option<String>,

    /// The 6-digit PIN a host shows when it requires pairing.
    ///
    /// Needed only the first time this viewer connects to such a host.
    #[arg(long, value_name = "PIN", env = "RENDERD_PIN", hide_env_values = true)]
    pub pin: Option<String>,

    /// Ask the host to share the clipboard, both ways.
    ///
    /// The host must allow it too (`renderd-host --clipboard`) and pairs
    /// with a PIN first. Same as `viewer.clipboard = true` in the config.
    #[arg(long)]
    pub clipboard: bool,

    /// Ask the host to exchange files with this viewer.
    ///
    /// The host must allow it too (`renderd-host --file-transfer`) and pairs
    /// with a PIN first. Same as `viewer.file_transfer = true` in the config.
    #[arg(long)]
    pub file_transfer: bool,

    /// Ask the host to stream its audio to this viewer.
    ///
    /// The host must allow it too (`renderd-host --audio`) and pairs with a
    /// PIN first. Same as `viewer.audio = true` in the config.
    #[arg(long)]
    pub audio: bool,

    /// Look for hosts on the network for this many seconds, print them as
    /// one JSON array on stdout, and exit without connecting.
    ///
    /// The desktop app uses this to list the computers it can connect to.
    #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..=30))]
    pub list_hosts: Option<u64>,

    /// Write per-frame stage times to a CSV file at this path.
    ///
    /// One row per frame presented:
    /// `frame_id,recv_unix_us,transport_ms,reassembly_ms,decode_ms,present_ms`.
    /// Join it with the host's file using `latency-bench merge`. Off by
    /// default; rows are written by a thread of their own and dropped, never
    /// waited for, if the disk falls behind.
    #[arg(long, value_name = "PATH")]
    pub latency_csv: Option<std::path::PathBuf>,
}

impl ViewerCli {
    /// Turns on what `--clipboard`, `--file-transfer` and `--audio` ask for.
    /// A flag only turns a feature on; the config can also turn it on.
    pub const fn apply_feature_flags(&self, viewer: &mut renderd_config::ViewerConfig) {
        viewer.clipboard |= self.clipboard;
        viewer.file_transfer |= self.file_transfer;
        viewer.audio |= self.audio;
    }
}

/// How log lines are rendered.
#[derive(clap::ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogFormat {
    /// Human-readable lines.
    #[default]
    Text,
    /// One JSON object per line.
    Json,
}

/// Presentation path override.
#[derive(clap::ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RendererChoice {
    /// GPU presentation where available, software otherwise.
    #[default]
    Auto,
    /// Always use the CPU renderer.
    Soft,
}

/// Codec preference override.
#[derive(clap::ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CodecChoice {
    /// Use the platform's default preference order.
    #[default]
    Auto,
    /// Offer only H.264.
    H264,
    /// Offer only HEVC.
    Hevc,
}

impl CodecChoice {
    /// Returns the codec list to advertise in `SessionHello`.
    #[must_use]
    pub fn codecs(self) -> Vec<String> {
        match self {
            Self::Auto => crate::decode::preferred_codecs(),
            Self::H264 => vec!["h264".to_string()],
            Self::Hevc => vec!["hevc".to_string()],
        }
    }
}

/// Selectable video decoder implementation.
#[derive(clap::ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DecoderBackend {
    /// Media Foundation decoder MFT (default on Windows).
    #[default]
    Mf,
    /// Direct3D 12 video decoder.
    D3d12,
}

/// Parses a `--host` value into a socket address, defaulting the port when absent.
///
/// Accepts `host:port`, a bare IPv4 address, or a bracketed IPv6 literal.
///
/// # Errors
/// Returns a human-readable message naming the value that could not be parsed.
pub fn parse_host_arg(value: &str) -> Result<SocketAddr, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("host address is empty".to_string());
    }

    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        return Ok(addr);
    }

    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, DEFAULT_HOST_PORT));
    }

    Err(format!(
        "'{value}' is not a valid host address; expected 1.2.3.4, 1.2.3.4:4433, or [::1]:4433"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_bare_ipv4_uses_default_port() {
        let addr = parse_host_arg("192.168.1.42").unwrap();
        assert_eq!(addr.port(), DEFAULT_HOST_PORT);
        assert_eq!(addr.ip().to_string(), "192.168.1.42");
    }

    #[test]
    fn test_parse_ipv4_with_port() {
        let addr = parse_host_arg("10.0.0.7:5000").unwrap();
        assert_eq!(addr.port(), 5000);
    }

    #[test]
    fn test_parse_ipv6_forms() {
        assert_eq!(parse_host_arg("::1").unwrap().port(), DEFAULT_HOST_PORT);
        assert_eq!(parse_host_arg("[::1]:9000").unwrap().port(), 9000);
    }

    #[test]
    fn test_parse_rejects_garbage_with_a_useful_message() {
        let err = parse_host_arg("not-an-address").unwrap_err();
        assert!(
            err.contains("not-an-address"),
            "message names the input: {err}"
        );
        assert!(parse_host_arg("   ").is_err());
    }

    #[test]
    fn test_codec_choice_auto_matches_platform_preference() {
        assert_eq!(
            CodecChoice::Auto.codecs(),
            crate::decode::preferred_codecs()
        );
    }

    #[test]
    fn test_codec_choice_pins_a_single_codec() {
        assert_eq!(CodecChoice::H264.codecs(), vec!["h264".to_string()]);
        assert_eq!(CodecChoice::Hevc.codecs(), vec!["hevc".to_string()]);
    }

    #[test]
    fn test_renderer_choice_defaults_to_auto_and_can_be_forced_soft() {
        let cli = ViewerCli::parse_from(["renderd-viewer"]);
        assert_eq!(cli.renderer, RendererChoice::Auto);
        let cli = ViewerCli::parse_from(["renderd-viewer", "--renderer", "soft"]);
        assert_eq!(cli.renderer, RendererChoice::Soft);
    }

    #[test]
    fn test_log_format_defaults_to_text_and_accepts_json() {
        let cli = ViewerCli::parse_from(["renderd-viewer"]);
        assert_eq!(cli.log_format, LogFormat::Text);
        let cli = ViewerCli::parse_from(["renderd-viewer", "--log-format", "json"]);
        assert_eq!(cli.log_format, LogFormat::Json);
        assert!(ViewerCli::try_parse_from(["renderd-viewer", "--log-format", "xml"]).is_err());
    }

    #[test]
    fn test_decoder_backend_defaults_to_media_foundation() {
        let cli = ViewerCli::parse_from(["renderd-viewer"]);
        assert_eq!(cli.decoder, DecoderBackend::Mf);
    }

    #[test]
    fn test_decoder_backend_can_be_overridden() {
        let cli = ViewerCli::parse_from(["renderd-viewer", "--decoder", "d3d12"]);
        assert_eq!(cli.decoder, DecoderBackend::D3d12);
    }

    #[test]
    fn test_feature_flags_are_off_unless_asked_for() {
        let mut viewer = renderd_config::ViewerConfig::default();
        ViewerCli::parse_from(["renderd-viewer"]).apply_feature_flags(&mut viewer);
        assert_eq!(viewer, renderd_config::ViewerConfig::default());

        ViewerCli::parse_from(["renderd-viewer", "--clipboard", "--audio"])
            .apply_feature_flags(&mut viewer);
        assert!(viewer.clipboard && viewer.audio && !viewer.file_transfer);

        ViewerCli::parse_from(["renderd-viewer", "--file-transfer"])
            .apply_feature_flags(&mut viewer);
        assert!(viewer.file_transfer && viewer.clipboard, "flags only add");
    }

    #[test]
    fn test_latency_csv_is_off_unless_asked_for() {
        assert!(ViewerCli::parse_from(["renderd-viewer"])
            .latency_csv
            .is_none());
        let cli = ViewerCli::parse_from(["renderd-viewer", "--latency-csv", "viewer.csv"]);
        assert_eq!(
            cli.latency_csv,
            Some(std::path::PathBuf::from("viewer.csv"))
        );
    }

    #[test]
    fn test_cli_parses_host_and_flags() {
        let cli = ViewerCli::parse_from([
            "renderd-viewer",
            "--host",
            "192.168.1.42",
            "--fullscreen",
            "--width",
            "2560",
        ]);
        assert_eq!(cli.host.as_deref(), Some("192.168.1.42"));
        assert!(cli.fullscreen);
        assert_eq!(cli.width, Some(2560));
    }

    #[test]
    fn test_cli_parses_rendezvous_and_code() {
        let cli = ViewerCli::parse_from([
            "renderd-viewer",
            "--rendezvous",
            "relay.example.com:7300",
            "--code",
            "abcd-efgh",
        ]);
        assert_eq!(cli.rendezvous.as_deref(), Some("relay.example.com:7300"));
        assert_eq!(cli.code.as_deref(), Some("abcd-efgh"));
    }

    #[test]
    fn test_code_and_host_do_not_mix() {
        assert!(ViewerCli::try_parse_from([
            "renderd-viewer",
            "--host",
            "192.168.1.42",
            "--code",
            "ABCD-EFGH",
        ])
        .is_err());
    }
}
