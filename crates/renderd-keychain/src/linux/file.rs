//! File-backed credential store for Linux systems with no Secret Service.
//!
//! Headless hosts (servers, containers, minimal desktops) often run no keyring daemon. This
//! store keeps the pairings in one JSON file under the XDG data directory instead.

use std::path::PathBuf;

/// File name of the store inside the `renderd` data directory.
const FILE_NAME: &str = "pairings.json";

/// Returns the default store location: `$XDG_DATA_HOME/renderd/pairings.json`, or
/// `~/.local/share/renderd/pairings.json` when `XDG_DATA_HOME` is unset.
///
/// Returns `None` when neither `XDG_DATA_HOME` nor `HOME` gives an absolute path.
#[must_use]
pub fn default_path() -> Option<PathBuf> {
    resolve_default_path(
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

/// Picks the store path from the XDG variables, ignoring relative values as the spec says.
fn resolve_default_path(xdg_data_home: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    let base = xdg_data_home.filter(|p| p.is_absolute()).or_else(|| {
        home.filter(|p| p.is_absolute())
            .map(|h| h.join(".local/share"))
    })?;
    Some(base.join("renderd").join(FILE_NAME))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_path_prefers_absolute_xdg_data_home() {
        let p = resolve_default_path(Some("/data".into()), Some("/home/u".into()));
        assert_eq!(p, Some(PathBuf::from("/data/renderd/pairings.json")));
    }

    #[test]
    fn test_default_path_falls_back_to_home() {
        let p = resolve_default_path(None, Some("/home/u".into()));
        assert_eq!(
            p,
            Some(PathBuf::from("/home/u/.local/share/renderd/pairings.json"))
        );

        // A relative XDG_DATA_HOME is invalid per the spec and must be ignored.
        let p = resolve_default_path(Some("relative".into()), Some("/home/u".into()));
        assert_eq!(
            p,
            Some(PathBuf::from("/home/u/.local/share/renderd/pairings.json"))
        );
    }

    #[test]
    fn test_default_path_needs_some_absolute_base() {
        assert_eq!(resolve_default_path(None, None), None);
        assert_eq!(resolve_default_path(None, Some("home".into())), None);
    }
}
