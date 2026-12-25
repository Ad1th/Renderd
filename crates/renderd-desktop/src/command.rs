//! Command lines for the child processes.

use crate::settings::{DisplayMode, HostSettings, ViewerSettings};

/// Arguments every child gets, whatever the settings.
///
/// JSON logs are how the app follows the session, and `--exit-with-parent`
/// makes sure the child never outlives the app.
fn common_args() -> Vec<String> {
    vec![
        "--log-format".to_string(),
        "json".to_string(),
        "--exit-with-parent".to_string(),
    ]
}

/// Arguments for `renderd-host` that match `settings`.
#[must_use]
pub fn host_args(settings: &HostSettings) -> Vec<String> {
    let mut args = common_args();
    // A saved setting can name a mode this computer lacks.
    let mode = settings.mode.effective();
    args.extend([
        "--port".to_string(),
        settings.port.to_string(),
        "--mode".to_string(),
        mode.as_arg().to_string(),
    ]);
    // macOS and Windows pick a display by number. On Linux the desktop's
    // own screen picker chooses what to share when the host starts.
    if mode == DisplayMode::Mirror && cfg!(any(target_os = "macos", target_os = "windows")) {
        args.push("--display-id".to_string());
        args.push(settings.display_id.to_string());
    }
    if settings.smooth {
        args.push("--smooth".to_string());
    }
    // The host turns on PIN pairing by itself when control is allowed.
    if settings.allow_control {
        args.push("--remote-input".to_string());
    }
    // Pairing is forced by the host here too.
    if settings.invite {
        args.push("--invite".to_string());
    }
    if let Some(server) = settings
        .rendezvous
        .as_deref()
        .map(str::trim)
        .filter(|server| !server.is_empty())
    {
        args.push("--rendezvous".to_string());
        args.push(server.to_string());
    }
    args
}

/// Arguments for `renderd-viewer` that match `settings`.
///
/// With `host` the viewer dials that address directly. Without it the viewer
/// looks for a host on the local network by itself.
#[must_use]
pub fn viewer_args(settings: &ViewerSettings, host: Option<&str>) -> Vec<String> {
    let mut args = common_args();
    args.extend(["--codec".to_string(), settings.codec.as_arg().to_string()]);
    if let Some(addr) = host {
        args.push("--host".to_string());
        args.push(addr.to_string());
    }
    if settings.fullscreen {
        args.push("--fullscreen".to_string());
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Codec;

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    fn default_host_args_extend_on_the_standard_port() {
        assert_eq!(
            host_args(&HostSettings::default()),
            [
                "--log-format",
                "json",
                "--exit-with-parent",
                "--port",
                "4433",
                "--mode",
                "extend"
            ]
        );
    }

    #[test]
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    fn default_host_args_mirror_on_the_standard_port() {
        assert_eq!(
            host_args(&HostSettings::default()),
            [
                "--log-format",
                "json",
                "--exit-with-parent",
                "--port",
                "4433",
                "--mode",
                "mirror"
            ]
        );
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn mirror_mode_names_the_display() {
        let settings = HostSettings {
            mode: DisplayMode::Mirror,
            display_id: 2,
            ..HostSettings::default()
        };
        let args = host_args(&settings);
        assert!(args.windows(2).any(|w| w == ["--mode", "mirror"]));
        assert!(args.windows(2).any(|w| w == ["--display-id", "2"]));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn mirror_mode_leaves_the_choice_of_screen_to_the_desktop() {
        let settings = HostSettings {
            mode: DisplayMode::Mirror,
            display_id: 2,
            ..HostSettings::default()
        };
        let args = host_args(&settings);
        assert!(args.windows(2).any(|w| w == ["--mode", "mirror"]));
        assert!(!args.contains(&"--display-id".to_string()));
    }

    #[test]
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    fn a_saved_extend_mode_is_not_passed_where_it_cannot_work() {
        let settings = HostSettings {
            mode: DisplayMode::Extend,
            ..HostSettings::default()
        };
        assert!(host_args(&settings)
            .windows(2)
            .any(|w| w == ["--mode", "mirror"]));
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    fn extend_mode_does_not_pass_a_display() {
        let settings = HostSettings {
            display_id: 2,
            ..HostSettings::default()
        };
        assert!(!host_args(&settings).contains(&"--display-id".to_string()));
    }

    #[test]
    fn smooth_adds_its_flag() {
        let settings = HostSettings {
            smooth: true,
            ..HostSettings::default()
        };
        assert_eq!(host_args(&settings).last().unwrap(), "--smooth");
    }

    #[test]
    fn control_is_not_offered_unless_allowed() {
        assert!(!host_args(&HostSettings::default()).contains(&"--remote-input".to_string()));
    }

    #[test]
    fn allowing_control_adds_the_remote_input_flag() {
        let settings = HostSettings {
            allow_control: true,
            smooth: true,
            ..HostSettings::default()
        };
        let args = host_args(&settings);
        assert_eq!(
            args.iter().filter(|arg| *arg == "--remote-input").count(),
            1
        );
        assert!(args.contains(&"--smooth".to_string()));
    }

    #[test]
    fn viewer_without_a_host_relies_on_discovery() {
        let args = viewer_args(&ViewerSettings::default(), None);
        assert_eq!(
            args,
            [
                "--log-format",
                "json",
                "--exit-with-parent",
                "--codec",
                "auto"
            ]
        );
    }

    #[test]
    fn viewer_passes_host_codec_and_fullscreen() {
        let settings = ViewerSettings {
            fullscreen: true,
            codec: Codec::H264,
            ..ViewerSettings::default()
        };
        let args = viewer_args(&settings, Some("10.0.0.5:4433"));
        assert!(args.windows(2).any(|w| w == ["--host", "10.0.0.5:4433"]));
        assert!(args.windows(2).any(|w| w == ["--codec", "h264"]));
        assert!(args.contains(&"--fullscreen".to_string()));
    }

    #[test]
    fn test_host_passes_the_rendezvous_server_only_when_set() {
        assert!(!host_args(&HostSettings::default()).contains(&"--rendezvous".to_string()));
        let settings = HostSettings {
            rendezvous: Some(" relay.example.com:7300 ".to_string()),
            ..HostSettings::default()
        };
        assert!(host_args(&settings)
            .windows(2)
            .any(|w| w == ["--rendezvous", "relay.example.com:7300"]));
        let blank = HostSettings {
            rendezvous: Some("  ".to_string()),
            ..HostSettings::default()
        };
        assert!(!host_args(&blank).contains(&"--rendezvous".to_string()));
    }
}
