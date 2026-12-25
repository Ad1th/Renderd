//! Configuration schema structs and default value definitions.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Default `max_file_bytes`: the largest file either side accepts (2 GiB).
pub const DEFAULT_MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Default `host.clipboard_max_bytes`: the largest clipboard the host sends
/// or takes (16 MiB). One clipboard update is never more than 60 KiB on the
/// wire, so in practice only a lower value has an effect.
pub const DEFAULT_CLIPBOARD_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Folder received files go to when no `file_inbox` is set:
/// `Downloads/Renderd` in the user's home folder. `None` if the home folder
/// is unknown.
#[must_use]
pub fn default_file_inbox() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|h| !h.is_empty()))?;
    Some(PathBuf::from(home).join("Downloads").join("Renderd"))
}

const fn default_max_file_bytes() -> u64 {
    DEFAULT_MAX_FILE_BYTES
}

const fn default_clipboard_max_bytes() -> u64 {
    DEFAULT_CLIPBOARD_MAX_BYTES
}

/// Top-level application configuration container.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RenderdConfig {
    /// macOS Host daemon configuration section.
    #[serde(default)]
    pub host: HostConfig,

    /// Windows Viewer client configuration section.
    #[serde(default)]
    pub viewer: ViewerConfig,

    /// Network transport configuration section.
    #[serde(default)]
    pub network: NetworkConfig,

    /// Cryptography and authentication configuration section.
    #[serde(default)]
    pub crypto: CryptoConfig,

    /// Adaptive Bitrate (ABR) algorithm configuration section.
    #[serde(default)]
    pub abr: AbrConfig,
}

/// Host display capture and video encoding parameters.
// Each bool is a `true`/`false` switch in the TOML file.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostConfig {
    /// Display index to capture (0 = primary display).
    pub display_id: u32,

    /// Target capture framerate in frames per second.
    pub target_fps: u32,

    /// Starting bitrate in kbps. Sharp mode raises this for dense displays,
    /// within the ABR range. Use `abr.max_bitrate_kbps` for a hard ceiling.
    pub max_bitrate_kbps: u32,

    /// Hardware video encoder codec ("hevc" or "h264").
    pub codec: String,

    /// Enable vsync phase synchronization with viewer.
    pub vsync_phase_sync: bool,

    /// Create a virtual display sized to the viewer and stream that, so the viewer
    /// becomes an *additional* desktop. When `false` (or when the virtual display
    /// API is unavailable) the host mirrors the display selected by `display_id`.
    #[serde(default = "default_extend_display")]
    pub extend_display: bool,

    /// Tallest video the host will encode, in pixels; the width follows the
    /// display's aspect ratio. `0` keeps the physical size in sharp mode.
    /// Smooth mode sizes the picture to fit `abr.max_bitrate_kbps`.
    #[serde(default)]
    pub max_stream_height: u32,

    /// Let the encoded resolution drop below the session's size when the link
    /// calls for it, and come back up after; `smooth_motion` decides when.
    /// `false` keeps every frame at the session's size.
    #[serde(default = "default_adaptive_resolution")]
    pub adaptive_resolution: bool,

    /// Favour smooth motion over a sharp picture on a slow link. `false` (the
    /// default) keeps the stream at full size, motion included, and drops the
    /// resolution only while the link is unstable. `true` drops it whenever the
    /// bitrate cannot feed the full size, even on a steady link, and sharpens
    /// the screen once it is still: on a slow link a full-screen change at
    /// 1080p is a frame of 80 KB or more, a third of a second at 2 Mbps, so
    /// fewer pixels keep motion responsive.
    #[serde(default)]
    pub smooth_motion: bool,

    /// Let the viewer control this computer: its mouse, keyboard and scroll
    /// events are replayed on the streamed display. Off by default. Turning it
    /// on also turns on PIN pairing (`crypto.require_pairing`), so only a viewer
    /// that paired with this host's PIN can type or click here. On macOS the
    /// host also needs the Accessibility permission.
    #[serde(default)]
    pub remote_input: bool,

    /// Share the clipboard with the viewer, both ways. Off by default.
    /// Turning it on also turns on PIN pairing (`crypto.require_pairing`).
    #[serde(default)]
    pub clipboard_sync: bool,

    /// Let the viewer send files to this computer, and this computer send
    /// files to the viewer. Off by default. Turning it on also turns on PIN
    /// pairing (`crypto.require_pairing`).
    #[serde(default)]
    pub file_transfer: bool,

    /// Stream this computer's audio to the viewer. Off by default. Turning
    /// it on also turns on PIN pairing (`crypto.require_pairing`).
    #[serde(default)]
    pub audio: bool,

    /// Folder for files the viewer sends. Unset: `Downloads/Renderd` in the
    /// home folder (see [`HostConfig::file_inbox_dir`]).
    #[serde(default)]
    pub file_inbox: Option<PathBuf>,

    /// Folder whose files the host sends to the viewer. Unset: the host
    /// sends no files on its own.
    #[serde(default)]
    pub file_outbox: Option<PathBuf>,

    /// Largest file the host sends or takes, in bytes. Default 2 GiB.
    #[serde(default = "default_max_file_bytes")]
    pub max_file_bytes: u64,

    /// Largest clipboard the host sends or takes, in bytes. Default 16 MiB.
    /// One update is at most 60 KiB (text, or an image as PNG) whatever this
    /// says; a lower value lowers that limit.
    #[serde(default = "default_clipboard_max_bytes")]
    pub clipboard_max_bytes: u64,
}

impl HostConfig {
    /// Whether any setting that lets the viewer act on or read from this
    /// computer is on: remote input, clipboard, files or audio. Each of
    /// them needs PIN pairing.
    #[must_use]
    pub const fn needs_pairing(&self) -> bool {
        self.remote_input || self.clipboard_sync || self.file_transfer || self.audio
    }

    /// The folder received files go to: `file_inbox`, or
    /// [`default_file_inbox`] when it is unset.
    #[must_use]
    pub fn file_inbox_dir(&self) -> Option<PathBuf> {
        self.file_inbox.clone().or_else(default_file_inbox)
    }
}

const fn default_extend_display() -> bool {
    true
}

const fn default_adaptive_resolution() -> bool {
    true
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            display_id: 0,
            target_fps: 60,
            max_bitrate_kbps: 8_000,
            codec: "hevc".to_string(),
            vsync_phase_sync: true,
            extend_display: true,
            max_stream_height: 0,
            adaptive_resolution: true,
            smooth_motion: false,
            remote_input: false,
            clipboard_sync: false,
            file_transfer: false,
            audio: false,
            file_inbox: None,
            file_outbox: None,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            clipboard_max_bytes: DEFAULT_CLIPBOARD_MAX_BYTES,
        }
    }
}

/// Viewer display window and rendering parameters.
// Each bool is a `true`/`false` switch in the TOML file.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewerConfig {
    /// Initial display window width in pixels.
    pub window_width: u32,

    /// Initial display window height in pixels.
    pub window_height: u32,

    /// Start viewer in exclusive fullscreen mode.
    pub fullscreen: bool,

    /// Enable vertical synchronization on D3D12 present.
    pub vsync: bool,

    /// Enable D3D12 hardware video decode acceleration.
    pub hw_accel: bool,

    /// Target jitter buffer delay in milliseconds.
    ///
    /// **TODO:** RFC-0002 §19.3 eliminates the jitter buffer entirely for wired LAN
    /// operation. This field is a placeholder; implementation should confirm whether
    /// this becomes a Wi-Fi-mode tunable or is removed before the first public release.
    pub jitter_buffer_ms: u32,

    /// Ask the host to share the clipboard, both ways. Off by default. The
    /// host must also allow it (`host.clipboard_sync`) and needs a PIN.
    #[serde(default)]
    pub clipboard: bool,

    /// Ask the host to exchange files. Off by default. The host must also
    /// allow it (`host.file_transfer`) and needs a PIN.
    #[serde(default)]
    pub file_transfer: bool,

    /// Ask the host for its audio. Off by default. The host must also allow
    /// it (`host.audio`) and needs a PIN.
    #[serde(default)]
    pub audio: bool,

    /// Folder for files the host sends. Unset: `Downloads/Renderd` in the
    /// home folder (see [`ViewerConfig::file_inbox_dir`]).
    #[serde(default)]
    pub file_inbox: Option<PathBuf>,

    /// Largest file the viewer sends or takes, in bytes. Default 2 GiB.
    #[serde(default = "default_max_file_bytes")]
    pub max_file_bytes: u64,
}

impl ViewerConfig {
    /// The folder received files go to: `file_inbox`, or
    /// [`default_file_inbox`] when it is unset.
    #[must_use]
    pub fn file_inbox_dir(&self) -> Option<PathBuf> {
        self.file_inbox.clone().or_else(default_file_inbox)
    }
}

impl Default for ViewerConfig {
    fn default() -> Self {
        Self {
            window_width: 1920,
            window_height: 1080,
            fullscreen: false,
            vsync: true,
            hw_accel: true,
            jitter_buffer_ms: 10,
            clipboard: false,
            file_transfer: false,
            audio: false,
            file_inbox: None,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
        }
    }
}

/// QUIC network transport parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkConfig {
    /// IP address string to bind host daemon socket.
    pub bind_address: String,

    /// UDP port for host listener socket.
    pub listen_port: u16,

    /// QUIC Maximum Transmission Unit (MTU) in bytes.
    pub quic_mtu: u16,

    /// Peer connection timeout in milliseconds.
    pub connect_timeout_ms: u64,

    /// Rendezvous server as `host:port` (for example `relay.example.com:7300`), so
    /// a host and a viewer on different networks can find each other. `None`
    /// (the default) uses the LAN only. A host with this set always requires
    /// PIN pairing.
    #[serde(default)]
    pub rendezvous: Option<String>,

    /// SHA-256 of the rendezvous server's certificate, as hex. `None` accepts
    /// any certificate; the session is still protected by PIN pairing.
    #[serde(default)]
    pub rendezvous_pin_sha256: Option<String>,

    /// Fall back to the relay the rendezvous server offers when no direct
    /// path works. The relay only forwards encrypted packets.
    #[serde(default = "default_relay_allowed")]
    pub relay_allowed: bool,
}

const fn default_relay_allowed() -> bool {
    true
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            bind_address: "0.0.0.0".to_string(),
            listen_port: 4433,
            quic_mtu: 1350,
            connect_timeout_ms: 5000,
            rendezvous: None,
            rendezvous_pin_sha256: None,
            relay_allowed: true,
        }
    }
}

/// Cryptography and authentication settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CryptoConfig {
    /// Keychain / Credential Manager service name.
    pub keychain_service: String,

    /// Optional explicit pairing token hex string.
    pub pair_token: Option<String>,

    /// Host only: make each viewer pair with a 6-digit PIN before it can
    /// stream, and prove it is paired on every later connection.
    ///
    /// Off by default, so any viewer on the network can connect.
    ///
    /// Older templates had a `require_auth` key that did nothing. It is
    /// ignored now, so an old config file does not turn pairing on by
    /// surprise after an upgrade.
    pub require_pairing: bool,
}

impl Default for CryptoConfig {
    fn default() -> Self {
        Self {
            keychain_service: "dev.renderd.daemon".to_string(),
            pair_token: None,
            require_pairing: false,
        }
    }
}

/// Adaptive Bitrate (ABR) algorithm tuning parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AbrConfig {
    /// Minimum allowed encoder bitrate in kbps.
    pub min_bitrate_kbps: u32,

    /// Maximum allowed encoder bitrate in kbps.
    pub max_bitrate_kbps: u32,

    /// Bitrate step size for incremental adjustments in kbps.
    pub step_kbps: u32,

    /// Video frame loss rate (0.0 - 1.0) above which the bitrate stops probing upward.
    /// The bitrate is cut at five times this rate; lighter loss is resent.
    pub loss_threshold: f32,
}

/// Lowest bitrate the ABR controller will use, whatever `abr.min_bitrate_kbps` says.
pub const ABR_FLOOR_KBPS: u32 = 1_000;

impl AbrConfig {
    /// The `[min, max]` bitrate range the ABR controller works in, in kbps.
    ///
    /// The floor is never below [`ABR_FLOOR_KBPS`], and the ceiling never below the floor.
    #[must_use]
    pub fn range_kbps(&self) -> (u32, u32) {
        let min = self.min_bitrate_kbps.max(ABR_FLOOR_KBPS);
        (min, self.max_bitrate_kbps.max(min))
    }
}

impl RenderdConfig {
    /// Base starting rate before negotiating the viewer size and decoder limit.
    #[must_use]
    pub fn start_bitrate_kbps(&self) -> u32 {
        let (min, max) = self.abr.range_kbps();
        self.host.max_bitrate_kbps.clamp(min, max)
    }

    /// Moves `host.max_bitrate_kbps` into the ABR range, so the encoder and the
    /// start bitrate told to the viewer agree.
    ///
    /// A start outside the range used to be clamped only inside the ABR
    /// controller, and the viewer was told the unclamped value. Setting just
    /// `abr.max_bitrate_kbps` for a slow link is documented and common, so this
    /// clamps rather than rejecting the file. Returns `(configured, used)` when
    /// the value changed, for the caller to log.
    pub fn clamp_start_bitrate(&mut self) -> Option<(u32, u32)> {
        let configured = self.host.max_bitrate_kbps;
        let used = self.start_bitrate_kbps();
        self.host.max_bitrate_kbps = used;
        (used != configured).then_some((configured, used))
    }
}

impl Default for AbrConfig {
    fn default() -> Self {
        Self {
            min_bitrate_kbps: 1_500,
            max_bitrate_kbps: 50_000,
            step_kbps: 1_000,
            loss_threshold: 0.02,
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn test_renderd_config_defaults() {
        let config = RenderdConfig::default();
        assert_eq!(config.host.target_fps, 60);
        assert_eq!(config.viewer.window_width, 1920);
        assert_eq!(config.network.listen_port, 4433);
        assert!(!config.crypto.require_pairing);
        assert!(config.host.adaptive_resolution);
        assert!(!config.host.smooth_motion, "sharp unless asked for smooth");
        assert!((config.abr.loss_threshold - 0.02).abs() < f32::EPSILON);
        assert!(config.network.rendezvous.is_none());
        assert!(config.network.rendezvous_pin_sha256.is_none());
        assert!(config.network.relay_allowed);
    }

    /// Clipboard, files and audio are off on both sides unless asked for.
    #[test]
    fn test_peer_features_default_off() {
        let config = RenderdConfig::default();
        let host = &config.host;
        assert!(!host.clipboard_sync && !host.file_transfer && !host.audio);
        assert!(!host.needs_pairing());
        assert_eq!(host.file_inbox, None);
        assert_eq!(host.file_outbox, None);
        assert_eq!(host.max_file_bytes, 2 * 1024 * 1024 * 1024);
        assert_eq!(host.clipboard_max_bytes, 16 * 1024 * 1024);

        let viewer = &config.viewer;
        assert!(!viewer.clipboard && !viewer.file_transfer && !viewer.audio);
        assert_eq!(viewer.file_inbox, None);
        assert_eq!(viewer.max_file_bytes, DEFAULT_MAX_FILE_BYTES);
    }

    #[test]
    fn test_each_peer_feature_needs_pairing() {
        let switches: [fn(&mut HostConfig); 4] = [
            |h| h.remote_input = true,
            |h| h.clipboard_sync = true,
            |h| h.file_transfer = true,
            |h| h.audio = true,
        ];
        for turn_on in switches {
            let mut host = HostConfig::default();
            turn_on(&mut host);
            assert!(host.needs_pairing());
        }
    }

    #[test]
    fn test_file_inbox_dir_prefers_the_configured_folder() {
        let mut host = HostConfig::default();
        assert_eq!(host.file_inbox_dir(), default_file_inbox());
        host.file_inbox = Some(PathBuf::from("/tmp/inbox"));
        assert_eq!(host.file_inbox_dir(), Some(PathBuf::from("/tmp/inbox")));

        let viewer = ViewerConfig {
            file_inbox: Some(PathBuf::from("in")),
            ..ViewerConfig::default()
        };
        assert_eq!(viewer.file_inbox_dir(), Some(PathBuf::from("in")));
    }

    #[test]
    fn test_default_file_inbox_is_downloads_renderd() {
        if let Some(dir) = default_file_inbox() {
            assert!(dir.ends_with(std::path::Path::new("Downloads").join("Renderd")));
        }
    }

    #[test]
    fn test_default_start_bitrate_is_inside_abr_range() {
        let mut config = RenderdConfig::default();
        assert_eq!(config.start_bitrate_kbps(), config.host.max_bitrate_kbps);
        assert_eq!(config.clamp_start_bitrate(), None);
    }

    #[test]
    fn test_start_above_the_ceiling_is_clamped_down() {
        // The README's slow-link advice: lower only the ABR ceiling.
        let mut config = RenderdConfig::default();
        config.abr.max_bitrate_kbps = 3_000;
        assert_eq!(config.clamp_start_bitrate(), Some((8_000, 3_000)));
        assert_eq!(config.host.max_bitrate_kbps, 3_000);
        assert_eq!(config.clamp_start_bitrate(), None, "stable once clamped");
    }

    #[test]
    fn test_start_below_the_floor_is_clamped_up() {
        let mut config = RenderdConfig::default();
        config.abr.min_bitrate_kbps = 9_000;
        config.abr.max_bitrate_kbps = 20_000;
        assert_eq!(config.clamp_start_bitrate(), Some((8_000, 9_000)));
    }

    #[test]
    fn test_abr_range_never_goes_below_the_floor() {
        let abr = AbrConfig {
            min_bitrate_kbps: 200,
            max_bitrate_kbps: 800,
            ..AbrConfig::default()
        };
        assert_eq!(abr.range_kbps(), (1_000, 1_000));
        let mut config = RenderdConfig {
            abr,
            ..RenderdConfig::default()
        };
        assert_eq!(config.clamp_start_bitrate(), Some((8_000, 1_000)));
    }
}
