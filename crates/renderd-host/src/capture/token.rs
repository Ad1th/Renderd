//! The screencast portal's restore token, kept between runs.
//!
//! The first time the host asks the xdg-desktop-portal for the screen, the
//! desktop shows a dialog to pick what to share. Asked to persist the
//! permission, the portal hands back a token that lets the next session skip
//! that dialog. Tokens are single use: every session started with one returns
//! a fresh one, which replaces it here.

use std::ffi::OsString;
use std::path::PathBuf;

/// Where the host keeps its state: `$XDG_STATE_HOME/renderd`, or
/// `~/.local/state/renderd` when that is unset.
///
/// The XDG base directory rules ignore a relative `XDG_STATE_HOME`, so this
/// does too.
#[must_use]
pub fn state_dir(xdg_state_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let base = xdg_state_home
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            home.map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".local").join("state"))
        })?;
    Some(base.join("renderd"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_state_dir_prefers_xdg_state_home() {
        assert_eq!(
            state_dir(Some("/xdg/state".into()), Some("/home/me".into())),
            Some(PathBuf::from("/xdg/state/renderd"))
        );
    }

    #[test]
    fn test_state_dir_falls_back_to_home() {
        let expected = Some(PathBuf::from("/home/me/.local/state/renderd"));
        assert_eq!(state_dir(None, Some("/home/me".into())), expected);
        // Empty or relative values are ignored, as the XDG rules say.
        assert_eq!(
            state_dir(Some("".into()), Some("/home/me".into())),
            expected
        );
        assert_eq!(
            state_dir(Some("state".into()), Some("/home/me".into())),
            expected
        );
        assert_eq!(state_dir(None, None), None);
    }
}
