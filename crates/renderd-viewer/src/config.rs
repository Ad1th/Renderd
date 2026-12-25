//! Application configuration for the Renderd Viewer client.

use crate::error::ViewerError;
use renderd_config::{ConfigBuilder, RenderdConfig, ValidateConfig};

/// Viewer application runtime configuration options.
#[derive(Debug, Clone)]
pub struct ViewerAppConfig {
    /// Inner unified [`RenderdConfig`].
    pub config: RenderdConfig,
    /// Window title string.
    pub window_title: String,
    /// Initial window width in physical pixels.
    pub window_width: u32,
    /// Initial window height in physical pixels.
    pub window_height: u32,
    /// Whether to start in borderless fullscreen mode.
    pub fullscreen: bool,
    /// Explicit host address supplied on the command line.
    ///
    /// When set, discovery is skipped and the viewer connects straight to this
    /// address — the reliable path when mDNS cannot cross the network between
    /// the two machines.
    pub manual_host: Option<std::net::SocketAddr>,
    /// Which decoder implementation to construct.
    pub decoder_backend: crate::cli::DecoderBackend,
    /// Codec preference to advertise during the handshake.
    pub codec_choice: crate::cli::CodecChoice,
    /// Presentation path: GPU where available, or forced software.
    pub renderer_choice: crate::cli::RendererChoice,
    /// Close the viewer when standard input closes.
    pub exit_with_parent: bool,
    /// PIN shown by a host that requires pairing (`--pin`).
    pub pairing_pin: Option<String>,
    /// Code of a host to reach through the rendezvous server (`--code`).
    /// When set, discovery is skipped.
    pub host_code: Option<renderd_rendezvous::HostCode>,
    /// A host's connection code (`--invite`). When set, discovery is skipped.
    pub invite: Option<renderd_rendezvous::Invite>,
}

impl Default for ViewerAppConfig {
    fn default() -> Self {
        Self {
            config: RenderdConfig::default(),
            window_title: "Renderd Viewer".to_string(),
            window_width: 1920,
            window_height: 1080,
            fullscreen: false,
            manual_host: None,
            decoder_backend: crate::cli::DecoderBackend::Mf,
            codec_choice: crate::cli::CodecChoice::Auto,
            renderer_choice: crate::cli::RendererChoice::Auto,
            exit_with_parent: false,
            pairing_pin: None,
            host_code: None,
            invite: None,
        }
    }
}

impl ViewerAppConfig {
    /// Loads configuration from default templates and layered environment overrides.
    ///
    /// # Errors
    /// Returns [`ViewerError::Config`] if configuration loading or validation fails.
    pub fn load() -> Result<Self, ViewerError> {
        let config = ConfigBuilder::new()
            .build()
            .map_err(|e| ViewerError::Config(format!("Failed to load config: {e}")))?;

        // The doc comment above has always claimed this can fail on invalid
        // config, but nothing actually called validate() — a config with, say,
        // window_width = 0 or an out-of-range quic_mtu loaded successfully and
        // was used unchecked. main.rs falls back to ViewerAppConfig::default()
        // on any Err from this function, so surfacing the failure here is safe.
        config
            .validate()
            .map_err(|e| ViewerError::Config(format!("Invalid config: {e}")))?;

        Ok(Self {
            window_title: format!("Renderd Viewer v{}", env!("CARGO_PKG_VERSION")),
            window_width: config.viewer.window_width,
            window_height: config.viewer.window_height,
            fullscreen: config.viewer.fullscreen,
            manual_host: None,
            decoder_backend: crate::cli::DecoderBackend::Mf,
            codec_choice: crate::cli::CodecChoice::Auto,
            renderer_choice: crate::cli::RendererChoice::Auto,
            exit_with_parent: false,
            pairing_pin: None,
            host_code: None,
            invite: None,
            config,
        })
    }
}

impl ViewerAppConfig {
    /// The clipboard, file and audio features this viewer asks the host for,
    /// from `viewer.clipboard`, `viewer.file_transfer` and `viewer.audio`.
    #[must_use]
    pub const fn requested_features(&self) -> renderd_proto::SessionFeatures {
        let viewer = &self.config.viewer;
        renderd_proto::SessionFeatures {
            clipboard: viewer.clipboard,
            files: viewer.file_transfer,
            audio: viewer.audio,
        }
    }

    /// How to reach the host by code, when a code and a rendezvous server
    /// (`network.rendezvous`) are both set.
    #[must_use]
    pub fn remote_route(&self) -> Option<crate::remote::RemoteRoute> {
        let network = &self.config.network;
        Some(crate::remote::RemoteRoute {
            server: network.rendezvous.clone()?,
            pin_sha256: network.rendezvous_pin_sha256.clone(),
            code: self.host_code?,
            relay_allowed: network.relay_allowed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_viewer_config_default() {
        let cfg = ViewerAppConfig::default();
        assert_eq!(cfg.window_width, 1920);
        assert_eq!(cfg.window_height, 1080);
        assert!(!cfg.fullscreen);
        assert!(cfg.manual_host.is_none());
        assert_eq!(
            cfg.requested_features(),
            renderd_proto::SessionFeatures::default()
        );
    }

    #[test]
    fn test_requested_features_follow_the_viewer_config() {
        let mut cfg = ViewerAppConfig::default();
        cfg.config.viewer.file_transfer = true;
        let wants = cfg.requested_features();
        assert!(wants.files && !wants.clipboard && !wants.audio);
    }

    #[test]
    fn test_remote_route_needs_both_code_and_server() {
        let mut cfg = ViewerAppConfig::default();
        assert!(cfg.remote_route().is_none());

        cfg.host_code = Some(renderd_rendezvous::HostCode::parse("ABCD-EFGH").unwrap());
        assert!(cfg.remote_route().is_none(), "no server yet");

        cfg.config.network.rendezvous = Some("relay.example.com:7300".to_string());
        cfg.config.network.relay_allowed = false;
        let route = cfg.remote_route().unwrap();
        assert_eq!(route.server, "relay.example.com:7300");
        assert_eq!(route.code.to_string(), "ABCD-EFGH");
        assert!(!route.relay_allowed);
    }
}
