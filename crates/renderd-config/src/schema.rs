//! Configuration schema structs and default value definitions.

use serde::{Deserialize, Serialize};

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

    /// Maximum allowed encoding bitrate in kbps.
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
    /// display's aspect ratio. `0` (the default) picks it automatically from
    /// `abr.max_bitrate_kbps`, so a slow link streams a scaled-down picture at
    /// full frame rate instead of a full-size one that cannot fit.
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
        }
    }
}

/// Viewer display window and rendering parameters.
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
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            bind_address: "0.0.0.0".to_string(),
            listen_port: 4433,
            quic_mtu: 1350,
            connect_timeout_ms: 5000,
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

    /// Packet loss rate (0.0 - 1.0) above which the bitrate stops probing upward.
    /// The bitrate is cut at five times this rate; lighter loss is resent.
    pub loss_threshold: f32,
}

impl Default for AbrConfig {
    fn default() -> Self {
        Self {
            min_bitrate_kbps: 1_500,
            max_bitrate_kbps: 10_000,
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
    }
}
