//! Choices the app remembers between runs.

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::role::Role;

/// How the viewer's screen is used by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DisplayMode {
    /// The viewer becomes an extra display next to the Mac's own.
    #[default]
    Extend,
    /// The viewer shows the same picture as one of the Mac's displays.
    Mirror,
}

impl DisplayMode {
    /// Whether this computer can add a virtual display for the viewer.
    ///
    /// The macOS, Linux and Windows hosts can. On Linux it takes a desktop
    /// whose screen sharing portal offers a virtual monitor; on Windows it
    /// takes the free Virtual Display Driver. Without them the host mirrors a
    /// monitor instead, with a warning.
    #[must_use]
    pub const fn extend_supported() -> bool {
        cfg!(any(
            target_os = "macos",
            target_os = "linux",
            target_os = "windows"
        ))
    }

    /// This mode, or mirror when this computer cannot extend.
    #[must_use]
    pub const fn effective(self) -> Self {
        match self {
            Self::Extend if !Self::extend_supported() => Self::Mirror,
            other => other,
        }
    }

    /// The mode a fresh install starts in.
    #[must_use]
    pub const fn platform_default() -> Self {
        Self::Extend.effective()
    }

    /// The value `renderd-host --mode` expects.
    #[must_use]
    pub const fn as_arg(self) -> &'static str {
        match self {
            Self::Extend => "extend",
            Self::Mirror => "mirror",
        }
    }
}

/// Which codec the viewer asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    /// Let the viewer pick what this machine decodes best.
    #[default]
    Auto,
    /// Only offer H.264.
    H264,
    /// Only offer HEVC.
    Hevc,
}

impl Codec {
    /// The value `renderd-viewer --codec` expects.
    #[must_use]
    pub const fn as_arg(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::H264 => "h264",
            Self::Hevc => "hevc",
        }
    }
}

/// UDP port the host listens on unless told otherwise.
pub const DEFAULT_PORT: u16 = 4433;

/// Options for sharing this computer's screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostSettings {
    /// Extend the desktop onto the viewer, or mirror a display.
    pub mode: DisplayMode,
    /// Favour smooth motion over sharpness on a slow link.
    pub smooth: bool,
    /// UDP port to listen on.
    pub port: u16,
    /// Display to mirror. Only used in mirror mode.
    pub display_id: u32,
    /// Let the viewer move the mouse and type on this computer.
    ///
    /// Off unless the user turns it on. The host then also asks every new
    /// viewer for a pairing PIN.
    pub allow_control: bool,
    /// Rendezvous server (`host:port`) that lets viewers on other networks
    /// reach this host by its code. The host then also asks every new viewer
    /// for a pairing PIN.
    pub rendezvous: Option<String>,
    /// Show a connection code that lets a viewer on another network connect
    /// with no server. The host then also asks every new viewer for a
    /// pairing PIN.
    pub invite: bool,
}

impl Default for HostSettings {
    fn default() -> Self {
        Self {
            mode: DisplayMode::platform_default(),
            smooth: false,
            port: DEFAULT_PORT,
            display_id: 0,
            allow_control: false,
            rendezvous: None,
            invite: false,
        }
    }
}

/// Options for showing another computer's screen.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewerSettings {
    /// Open the stream in borderless fullscreen.
    pub fullscreen: bool,
    /// Codec to ask the host for.
    pub codec: Codec,
    /// Hosts connected to by address before, newest first.
    pub recent_hosts: Vec<String>,
}

/// How the app keeps itself up to date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    /// Ask GitHub for a newer release each time the app opens.
    pub check: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self { check: true }
    }
}

/// What the app does when it opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LaunchSettings {
    /// Start sharing (or connect to the last host) as soon as the app opens,
    /// once this computer has had one working session.
    pub on_open: bool,
    /// A session has reached streaming at least once. Until then the app
    /// waits for the first press of the button, so a fresh install never
    /// shares a screen by itself.
    pub used_before: bool,
}

impl Default for LaunchSettings {
    fn default() -> Self {
        Self {
            on_open: true,
            used_before: false,
        }
    }
}

impl LaunchSettings {
    /// Whether the app should start a session by itself now.
    #[must_use]
    pub const fn starts_on_open(&self) -> bool {
        self.on_open && self.used_before
    }
}

/// Everything the app saves to disk.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Which side this computer plays.
    pub role: Role,
    /// Options used when sharing.
    pub host: HostSettings,
    /// Options used when viewing.
    pub viewer: ViewerSettings,
    /// Update checks.
    pub updates: UpdateSettings,
    /// Starting by itself.
    pub launch: LaunchSettings,
}

/// How many recently used hosts are kept.
pub const MAX_RECENT_HOSTS: usize = 5;

impl ViewerSettings {
    /// Puts `addr` at the front of the recent hosts, without duplicates.
    pub fn remember_host(&mut self, addr: &str) {
        self.recent_hosts.retain(|known| known != addr);
        self.recent_hosts.insert(0, addr.to_string());
        self.recent_hosts.truncate(MAX_RECENT_HOSTS);
    }
}

impl Settings {
    /// Returns a copy with anything unusable replaced by a default.
    ///
    /// A settings file can be edited by hand or come from another machine, so
    /// a role this platform cannot run, extend mode where it does not exist,
    /// a zero port, or an overlong recent list are all repaired rather than
    /// rejected.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        if !self.role.supported_here() {
            self.role = Role::default();
        }
        self.host.mode = self.host.mode.effective();
        if self.host.port == 0 {
            self.host.port = DEFAULT_PORT;
        }
        self.viewer
            .recent_hosts
            .retain(|addr| !addr.trim().is_empty());
        self.viewer.recent_hosts.truncate(MAX_RECENT_HOSTS);
        self
    }
}

impl Settings {
    /// Loads settings from `path`.
    ///
    /// A missing or unreadable file gives the defaults: losing a preference
    /// is better than refusing to open.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<Self>(&text).ok())
            .unwrap_or_default()
            .sanitized()
    }
}

impl Settings {
    /// Writes the settings to `path`, creating its folder if needed.
    ///
    /// The file is written next to its destination and renamed into place, so
    /// a crash halfway cannot leave a truncated file behind.
    ///
    /// # Errors
    /// Returns the I/O error if the folder or file cannot be written.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, text)?;
        fs::rename(&temporary, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_file(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("renderd-desktop-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("settings.json")
    }

    #[test]
    fn defaults_use_the_standard_port_and_the_platform_mode() {
        let settings = Settings::default();
        assert_eq!(settings.host.port, DEFAULT_PORT);
        assert_eq!(
            settings.host.mode,
            if DisplayMode::extend_supported() {
                DisplayMode::Extend
            } else {
                DisplayMode::Mirror
            }
        );
        assert!(!settings.host.smooth);
        assert_eq!(settings.viewer.codec, Codec::Auto);
    }

    #[test]
    fn update_checks_are_on_by_default_and_in_old_files() {
        assert!(Settings::default().updates.check);
        let path = scratch_file("updates");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"host":{"port":5000}}"#).unwrap();
        assert!(Settings::load(&path).updates.check);
    }

    #[test]
    fn a_fresh_install_never_starts_by_itself() {
        let launch = Settings::default().launch;
        assert!(launch.on_open);
        assert!(!launch.starts_on_open());
        let used = LaunchSettings {
            used_before: true,
            ..LaunchSettings::default()
        };
        assert!(used.starts_on_open());
    }

    #[test]
    fn control_is_off_by_default() {
        assert!(!Settings::default().host.allow_control);
    }

    #[test]
    fn allow_control_round_trips_and_old_files_leave_it_off() {
        let path = scratch_file("allow-control");
        let mut settings = Settings::default();
        settings.host.allow_control = true;
        settings.save(&path).unwrap();
        assert!(Settings::load(&path).host.allow_control);

        fs::write(&path, r#"{"host":{"port":5000}}"#).unwrap();
        assert!(!Settings::load(&path).host.allow_control);
    }

    #[test]
    fn settings_round_trip_through_a_file() {
        let path = scratch_file("round-trip");
        let mut settings = Settings::default();
        settings.host.smooth = true;
        settings.host.port = 5000;
        settings.viewer.remember_host("10.0.0.5:4433");
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path), settings);
    }

    #[test]
    fn a_missing_file_gives_defaults() {
        let path = scratch_file("missing");
        assert_eq!(Settings::load(&path), Settings::default());
    }

    #[test]
    fn a_corrupt_file_gives_defaults() {
        let path = scratch_file("corrupt");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{ not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
    }

    #[test]
    fn partial_files_fill_in_the_rest() {
        let path = scratch_file("partial");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"host":{"smooth":true},"future_key":1}"#).unwrap();
        let settings = Settings::load(&path);
        assert!(settings.host.smooth);
        assert_eq!(settings.host.port, DEFAULT_PORT);
    }

    #[test]
    fn a_zero_port_is_repaired() {
        let mut settings = Settings::default();
        settings.host.port = 0;
        assert_eq!(settings.sanitized().host.port, DEFAULT_PORT);
    }

    #[test]
    fn recent_hosts_are_unique_newest_first_and_capped() {
        let mut viewer = ViewerSettings::default();
        for n in 0..8 {
            viewer.remember_host(&format!("10.0.0.{n}:4433"));
        }
        viewer.remember_host("10.0.0.5:4433");
        assert_eq!(viewer.recent_hosts.len(), MAX_RECENT_HOSTS);
        assert_eq!(viewer.recent_hosts[0], "10.0.0.5:4433");
        let unique: std::collections::HashSet<_> = viewer.recent_hosts.iter().collect();
        assert_eq!(unique.len(), viewer.recent_hosts.len());
    }

    #[test]
    fn blank_recent_hosts_are_dropped() {
        let mut settings = Settings::default();
        settings.viewer.recent_hosts = vec![" ".to_string(), "10.0.0.1:4433".to_string()];
        assert_eq!(settings.sanitized().viewer.recent_hosts, ["10.0.0.1:4433"]);
    }

    #[test]
    fn an_unsupported_role_falls_back() {
        let settings = Settings {
            role: Role::Host,
            ..Settings::default()
        }
        .sanitized();
        assert!(settings.role.supported_here());
    }

    #[test]
    fn extend_is_kept_where_the_host_supports_it_and_becomes_mirror_elsewhere() {
        let mut settings = Settings::default();
        settings.host.mode = DisplayMode::Extend;
        let expected = if DisplayMode::extend_supported() {
            DisplayMode::Extend
        } else {
            DisplayMode::Mirror
        };
        assert_eq!(settings.sanitized().host.mode, expected);
    }

    #[test]
    fn mirror_is_never_changed() {
        assert_eq!(DisplayMode::Mirror.effective(), DisplayMode::Mirror);
    }
}
