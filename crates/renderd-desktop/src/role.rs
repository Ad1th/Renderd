//! Which side of the stream this computer plays.

use serde::{Deserialize, Serialize};

/// The part this computer plays in a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Shares its screen. Runs `renderd-host`.
    Host,
    /// Shows another computer's screen. Runs `renderd-viewer`.
    Viewer,
}

impl Role {
    /// File name of the binary that does the work, without an extension.
    #[must_use]
    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::Host => "renderd-host",
            Self::Viewer => "renderd-viewer",
        }
    }
}

impl Role {
    /// The role a fresh install starts in.
    ///
    /// A Mac shares its screen. Linux and Windows can share too, but most
    /// people use them to view, so they start as a viewer and the role can be
    /// switched in settings.
    #[must_use]
    pub const fn default_for_platform() -> Self {
        if cfg!(target_os = "macos") {
            Self::Host
        } else {
            Self::Viewer
        }
    }

    /// Whether this role can run on the current operating system at all.
    #[must_use]
    pub const fn supported_here(self) -> bool {
        match self {
            Self::Host => cfg!(any(
                target_os = "macos",
                target_os = "linux",
                target_os = "windows"
            )),
            Self::Viewer => true,
        }
    }
}

impl Default for Role {
    fn default() -> Self {
        Self::default_for_platform()
    }
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Host => "host",
            Self::Viewer => "viewer",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_names_match_the_workspace_binaries() {
        assert_eq!(Role::Host.binary_name(), "renderd-host");
        assert_eq!(Role::Viewer.binary_name(), "renderd-viewer");
    }

    #[test]
    fn default_role_is_supported_on_this_platform() {
        assert!(Role::default().supported_here());
    }

    #[test]
    fn serializes_as_a_lowercase_word() {
        assert_eq!(serde_json::to_string(&Role::Host).unwrap(), "\"host\"");
        let role: Role = serde_json::from_str("\"viewer\"").unwrap();
        assert_eq!(role, Role::Viewer);
        assert_eq!(Role::Viewer.to_string(), "viewer");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn linux_can_share_but_starts_as_a_viewer() {
        assert!(Role::Host.supported_here());
        assert_eq!(Role::default(), Role::Viewer);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_mac_starts_as_a_host() {
        assert!(Role::Host.supported_here());
        assert_eq!(Role::default(), Role::Host);
    }

    #[test]
    #[cfg(windows)]
    fn windows_can_share_but_starts_as_a_viewer() {
        assert!(Role::Host.supported_here());
        assert_eq!(Role::default(), Role::Viewer);
    }

    #[test]
    fn viewer_is_supported_everywhere() {
        assert!(Role::Viewer.supported_here());
    }
}
