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

        validate_start_bitrate(&self.host, &self.abr)?;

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

/// Cross-section check between `[host]` and `[abr]`.
///
/// `host.max_bitrate_kbps` is the bitrate the encoder starts at; the ABR
/// controller then moves it within `[abr.min_bitrate_kbps, abr.max_bitrate_kbps]`.
/// A start outside that range used to be clamped without a word, so a host set
/// to 50 Mbps under a 10 Mbps ABR ceiling quietly streamed at 10 Mbps and told
/// the viewer it had started at 50. Reject it so the conflict is seen.
fn validate_start_bitrate(
    host: &crate::schema::HostConfig,
    abr: &crate::schema::AbrConfig,
) -> Result<(), ConfigError> {
    let start = host.max_bitrate_kbps;
    if start > abr.max_bitrate_kbps {
        return Err(ConfigError::ValidationError {
            field: "host.max_bitrate_kbps",
            reason: format!(
                "starting bitrate ({start} kbps) cannot exceed abr.max_bitrate_kbps ({} kbps)",
                abr.max_bitrate_kbps
            ),
        });
    }
    if start < abr.min_bitrate_kbps {
        return Err(ConfigError::ValidationError {
            field: "host.max_bitrate_kbps",
            reason: format!(
                "starting bitrate ({start} kbps) cannot be below abr.min_bitrate_kbps ({} kbps)",
                abr.min_bitrate_kbps
            ),
        });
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
    fn test_default_start_bitrate_is_inside_abr_range() {
        let config = RenderdConfig::default();
        assert!(config.host.max_bitrate_kbps <= config.abr.max_bitrate_kbps);
        assert!(config.host.max_bitrate_kbps >= config.abr.min_bitrate_kbps);
    }

    #[test]
    fn test_start_bitrate_above_abr_ceiling_is_rejected() {
        let mut config = RenderdConfig::default();
        config.abr.max_bitrate_kbps = 10_000;
        config.host.max_bitrate_kbps = 50_000;
        assert!(matches!(
            config.validate(),
            Err(ConfigError::ValidationError {
                field: "host.max_bitrate_kbps",
                ..
            })
        ));

        config.host.max_bitrate_kbps = 10_000;
        assert!(config.validate().is_ok(), "equal to the ceiling is fine");
    }

    #[test]
    fn test_start_bitrate_below_abr_floor_is_rejected() {
        let mut config = RenderdConfig::default();
        config.abr.min_bitrate_kbps = 5_000;
        config.host.max_bitrate_kbps = 2_000;
        assert!(matches!(
            config.validate(),
            Err(ConfigError::ValidationError {
                field: "host.max_bitrate_kbps",
                ..
            })
        ));

        config.host.max_bitrate_kbps = 5_000;
        assert!(config.validate().is_ok(), "equal to the floor is fine");
    }
}
