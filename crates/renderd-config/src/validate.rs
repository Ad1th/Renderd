//! Configuration semantic validation rules and checks.

use crate::error::ConfigError;
use crate::schema::RenderdConfig;

/// Extension trait for validating configuration fields.
pub trait ValidateConfig {
    /// Performs semantic validation over all configuration sections.
    ///
    /// # Errors
    /// Returns [`ConfigError::ValidationError`] if any field fails range or sanity bounds.
    fn validate(&self) -> Result<(), ConfigError>;
}

impl ValidateConfig for RenderdConfig {
    fn validate(&self) -> Result<(), ConfigError> {
        validate_host(&self.host)?;

        // Validate Viewer configuration
        if self.viewer.window_width < 640 {
            return Err(ConfigError::ValidationError {
                field: "viewer.window_width",
                reason: format!(
                    "window_width must be at least 640 pixels, got {}",
                    self.viewer.window_width
                ),
            });
        }

        if self.viewer.window_height < 480 {
            return Err(ConfigError::ValidationError {
                field: "viewer.window_height",
                reason: format!(
                    "window_height must be at least 480 pixels, got {}",
                    self.viewer.window_height
                ),
            });
        }

        if self.viewer.max_file_bytes == 0 {
            return Err(ConfigError::ValidationError {
                field: "viewer.max_file_bytes",
                reason: "max_file_bytes must be greater than zero".to_string(),
            });
        }

        if self.viewer.jitter_buffer_ms > 500 {
            return Err(ConfigError::ValidationError {
                field: "viewer.jitter_buffer_ms",
                reason: format!(
                    "jitter_buffer_ms cannot exceed 500 ms, got {}",
                    self.viewer.jitter_buffer_ms
                ),
            });
        }

        // Validate Network configuration
        if self.network.quic_mtu < 1200 || self.network.quic_mtu > 1500 {
            return Err(ConfigError::ValidationError {
                field: "network.quic_mtu",
                reason: format!(
                    "quic_mtu must be between 1200 and 1500 bytes, got {}",
                    self.network.quic_mtu
                ),
            });
        }

        if self.network.listen_port == 0 {
            return Err(ConfigError::ValidationError {
                field: "network.listen_port",
                reason: "listen_port must be greater than zero".to_string(),
            });
        }

        validate_rendezvous(&self.network)?;

        // Validate ABR configuration
        if self.abr.min_bitrate_kbps > self.abr.max_bitrate_kbps {
            return Err(ConfigError::ValidationError {
                field: "abr.min_bitrate_kbps",
                reason: format!(
                    "min_bitrate_kbps ({}) cannot exceed max_bitrate_kbps ({})",
                    self.abr.min_bitrate_kbps, self.abr.max_bitrate_kbps
                ),
            });
        }

        if self.abr.step_kbps == 0 {
            return Err(ConfigError::ValidationError {
                field: "abr.step_kbps",
                reason: "step_kbps must be greater than zero".to_string(),
            });
        }

        if self.abr.loss_threshold <= 0.0 || self.abr.loss_threshold >= 1.0 {
            return Err(ConfigError::ValidationError {
                field: "abr.loss_threshold",
                reason: format!(
                    "loss_threshold must be strictly between 0.0 and 1.0, got {}",
                    self.abr.loss_threshold
                ),
            });
        }

        Ok(())
    }
}

/// Range and sanity checks for the `[host]` section.
fn validate_host(host: &crate::schema::HostConfig) -> Result<(), ConfigError> {
    if host.target_fps < 1 || host.target_fps > 240 {
        return Err(ConfigError::ValidationError {
            field: "host.target_fps",
            reason: format!(
                "target_fps must be between 1 and 240 fps, got {}",
                host.target_fps
            ),
        });
    }

    if host.max_bitrate_kbps < 1_000 || host.max_bitrate_kbps > 200_000 {
        return Err(ConfigError::ValidationError {
            field: "host.max_bitrate_kbps",
            reason: format!(
                "max_bitrate_kbps must be between 1,000 and 200,000 kbps, got {}",
                host.max_bitrate_kbps
            ),
        });
    }

    if host.codec != "hevc" && host.codec != "h264" {
        return Err(ConfigError::ValidationError {
            field: "host.codec",
            reason: format!("codec must be 'hevc' or 'h264', got '{}'", host.codec),
        });
    }

    if host.max_file_bytes == 0 {
        return Err(ConfigError::ValidationError {
            field: "host.max_file_bytes",
            reason: "max_file_bytes must be greater than zero".to_string(),
        });
    }

    if host.clipboard_max_bytes == 0 {
        return Err(ConfigError::ValidationError {
            field: "host.clipboard_max_bytes",
            reason: "clipboard_max_bytes must be greater than zero".to_string(),
        });
    }

    if host.max_stream_height != 0 && !(360..=4320).contains(&host.max_stream_height) {
        return Err(ConfigError::ValidationError {
            field: "host.max_stream_height",
            reason: format!(
                "max_stream_height must be 0 (automatic) or between 360 and 4320, got {}",
                host.max_stream_height
            ),
        });
    }

    Ok(())
}

/// Shape checks for the rendezvous settings in `[network]`. The name is not
/// resolved here; that happens when the host or viewer starts.
fn validate_rendezvous(network: &crate::schema::NetworkConfig) -> Result<(), ConfigError> {
    if let Some(server) = &network.rendezvous {
        let port_ok = server.rsplit_once(':').is_some_and(|(host, port)| {
            !host.is_empty() && port.parse::<u16>().is_ok_and(|p| p != 0)
        });
        if !port_ok {
            return Err(ConfigError::ValidationError {
                field: "network.rendezvous",
                reason: format!(
                    "rendezvous must be host:port, for example relay.example.com:7300, got '{server}'"
                ),
            });
        }
    }

    if let Some(pin) = &network.rendezvous_pin_sha256 {
        if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ConfigError::ValidationError {
                field: "network.rendezvous_pin_sha256",
                reason: "rendezvous_pin_sha256 must be 64 hex digits".to_string(),
            });
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::schema::RenderdConfig;

    #[test]
    fn test_valid_default_config() {
        let config = RenderdConfig::default();
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_max_stream_height_bounds() {
        let mut config = RenderdConfig::default();
        for ok in [0, 360, 900, 4320] {
            config.host.max_stream_height = ok;
            assert!(config.validate().is_ok(), "{ok} should be accepted");
        }
        for bad in [1, 359, 4321] {
            config.host.max_stream_height = bad;
            assert!(config.validate().is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn test_zero_size_limits_are_rejected() {
        let mut config = RenderdConfig::default();
        config.host.max_file_bytes = 0;
        assert!(config.validate().is_err());

        let mut config = RenderdConfig::default();
        config.host.clipboard_max_bytes = 0;
        assert!(config.validate().is_err());

        let mut config = RenderdConfig::default();
        config.viewer.max_file_bytes = 0;
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_invalid_host_fps() {
        let mut config = RenderdConfig::default();
        config.host.target_fps = 300;
        assert!(matches!(
            config.validate(),
            Err(ConfigError::ValidationError {
                field: "host.target_fps",
                ..
            })
        ));
    }

    #[test]
    fn test_invalid_abr_bounds() {
        let mut config = RenderdConfig::default();
        config.abr.min_bitrate_kbps = 60_000;
        config.abr.max_bitrate_kbps = 50_000;
        assert!(matches!(
            config.validate(),
            Err(ConfigError::ValidationError {
                field: "abr.min_bitrate_kbps",
                ..
            })
        ));
    }

    #[test]
    fn test_rendezvous_settings_are_checked() {
        let mut config = RenderdConfig::default();
        for ok in [
            "relay.example.com:7300",
            "203.0.113.7:7300",
            "[2001:db8::1]:7300",
        ] {
            config.network.rendezvous = Some(ok.to_string());
            assert!(config.validate().is_ok(), "{ok} should be accepted");
        }
        for bad in [
            "relay.example.com",
            ":7300",
            "relay.example.com:0",
            "relay.example.com:port",
        ] {
            config.network.rendezvous = Some(bad.to_string());
            assert!(config.validate().is_err(), "{bad} should be rejected");
        }

        config.network.rendezvous = None;
        config.network.rendezvous_pin_sha256 = Some("ab".repeat(32));
        assert!(config.validate().is_ok());
        config.network.rendezvous_pin_sha256 = Some("xyz".to_string());
        assert!(matches!(
            config.validate(),
            Err(ConfigError::ValidationError {
                field: "network.rendezvous_pin_sha256",
                ..
            })
        ));
    }
}
