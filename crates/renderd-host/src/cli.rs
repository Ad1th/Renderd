//! Command-line argument parser for `renderd-host`.

use clap::Parser;
use std::path::PathBuf;

/// Display mirroring host agent for macOS and Linux.
// Each bool is an on/off command-line flag.
#[allow(clippy::struct_excessive_bools)]
#[derive(Parser, Debug, Clone, PartialEq, Eq)]
#[command(name = "renderd-host", author, version, about)]
pub struct HostCli {
    /// Path to optional TOML configuration file.
    #[arg(short, long)]
    pub config: Option<PathBuf>,

    /// Logging level (trace, debug, info, warn, error).
    #[arg(short, long, default_value = "info")]
    pub log_level: String,

    /// How log lines are written: `text` for people, `json` for programs.
    ///
    /// `json` writes one object per line with the message and its fields, which
    /// is what the desktop app reads to follow the daemon's state.
    #[arg(long, value_name = "FORMAT", default_value = "text")]
    pub log_format: LogFormat,

    /// Target display ID override.
    ///
    /// macOS only: on Linux the desktop's screen sharing dialog picks the
    /// display.
    #[arg(long)]
    pub display_id: Option<u32>,

    /// Listening UDP port override.
    #[arg(short, long)]
    pub port: Option<u16>,

    /// How the viewer's screen is used.
    ///
    /// `extend` (default) creates a virtual display sized to the viewer's monitor
    /// and streams that, so the viewer becomes an additional desktop. `mirror`
    /// streams the display selected by `--display-id` instead.
    ///
    /// On Linux the desktop asks which screen to share the first time and
    /// remembers the answer. `extend` needs a desktop that can create
    /// virtual monitors, and shares an existing monitor on one that cannot.
    #[arg(long, value_name = "MODE")]
    pub mode: Option<DisplayMode>,

    /// Favour smooth motion over a sharp picture on a slow link.
    ///
    /// By default the stream stays at full size and drops its resolution only
    /// while the link is unstable. With `--smooth` it drops whenever the bitrate
    /// cannot feed the full size, and sharpens the screen once it is still.
    /// Same as `host.smooth_motion = true` in the config file.
    #[arg(long)]
    pub smooth: bool,

    /// Let a paired viewer control this Mac's mouse and keyboard.
    ///
    /// Turns on PIN pairing as well, so only a viewer that paired with this
    /// host can type or click here. macOS asks for the Accessibility
    /// permission the first time. Same as `host.remote_input = true` in the
    /// config file.
    #[arg(long)]
    pub remote_input: bool,

    /// Share the clipboard with a paired viewer, both ways.
    ///
    /// Turns on PIN pairing as well. The viewer must ask for it too
    /// (`renderd-viewer --clipboard`). Same as `host.clipboard_sync = true` in
    /// the config file.
    #[arg(long)]
    pub clipboard: bool,

    /// Let a paired viewer and this host send each other files.
    ///
    /// Turns on PIN pairing as well. The viewer must ask for it too
    /// (`renderd-viewer --file-transfer`). Same as `host.file_transfer = true`
    /// in the config file.
    #[arg(long)]
    pub file_transfer: bool,

    /// Stream this computer's audio to a paired viewer.
    ///
    /// Turns on PIN pairing as well. The viewer must ask for it too
    /// (`renderd-viewer --audio`). Same as `host.audio = true` in the config
    /// file.
    #[arg(long)]
    pub audio: bool,

    /// Rendezvous server, as `host:port`, that lets a viewer on another
    /// network reach this host by its code, with no VPN.
    ///
    /// Turns on PIN pairing as well: the code is not a secret, the PIN is.
    /// Same as `network.rendezvous` in the config file.
    #[arg(long, value_name = "HOST:PORT", env = "RENDERD_RENDEZVOUS")]
    pub rendezvous: Option<String>,

    /// Print a connection code that lets a viewer on another network reach
    /// this host with no server of your own, through free public STUN
    /// servers. Paste the viewer's reply code here (on standard input) when
    /// both computers are behind NAT.
    ///
    /// Turns on PIN pairing as well: the code is not a secret, the PIN is.
    #[arg(long)]
    pub invite: bool,

    /// Where the picture comes from.
    ///
    /// `screen` (default) captures the desktop. On Linux, `test-pattern`
    /// streams moving colour bars drawn by the host instead, for testing on a
    /// machine with no display.
    #[arg(
        long,
        value_name = "SOURCE",
        default_value = "screen",
        env = "RENDERD_HOST_SOURCE"
    )]
    pub source: CaptureSource,

    /// Stop when standard input closes.
    ///
    /// The desktop app starts the daemon with a pipe on standard input and
    /// holds the other end. If the app goes away for any reason the pipe
    /// closes, and the daemon shuts down instead of running on unseen.
    #[arg(long)]
    pub exit_with_parent: bool,

    /// Write per-frame stage times to a CSV file at this path.
    ///
    /// One row per frame sent: `frame_id,capture_ms,encode_ms,queue_ms,send_unix_us`.
    /// Join it with the viewer's file using `latency-bench merge`. Off by
    /// default; rows are written by a thread of their own and dropped, never
    /// waited for, if the disk falls behind.
    #[arg(long, value_name = "PATH")]
    pub latency_csv: Option<PathBuf>,
}

/// Whether the viewer extends or mirrors the host desktop.
#[derive(clap::ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DisplayMode {
    /// Add a virtual display and stream it (the viewer is a second monitor).
    #[default]
    Extend,
    /// Stream an existing display.
    Mirror,
}

/// What the host captures for the viewer.
#[derive(clap::ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptureSource {
    /// The desktop.
    #[default]
    Screen,
    /// A generated moving test pattern, for machines without a display.
    #[cfg(target_os = "linux")]
    TestPattern,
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
