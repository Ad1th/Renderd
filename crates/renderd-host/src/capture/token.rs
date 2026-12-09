//! The screencast portal's restore token, kept between runs.
//!
//! The first time the host asks the xdg-desktop-portal for the screen, the
//! desktop shows a dialog to pick what to share. Asked to persist the
//! permission, the portal hands back a token that lets the next session skip
//! that dialog. Tokens are single use: every session started with one returns
//! a fresh one, which replaces it here.
//!
//! A token restores the earlier choice, whatever source types the next
//! request asks for. A token from mirroring a monitor would restore that
//! monitor when extend mode asks for a virtual one, so each kind of source
//! keeps its own token.
//!
//! With remote input on, the host asks the Remote Desktop portal for the
//! screen and the keyboard and pointer together. That portal hands back its
//! own tokens, which the plain screencast portal does not accept, so they are
//! kept apart from the screencast ones.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::error::HostError;

/// The kind of screen a token restores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    /// An existing monitor (mirror mode).
    Monitor,
    /// A virtual monitor the compositor creates for the session (extend mode).
    Virtual,
}

impl TokenKind {
    const fn file_name(self, remote_desktop: bool) -> &'static str {
        match (self, remote_desktop) {
            (Self::Monitor, false) => "portal-restore-token",
            (Self::Virtual, false) => "portal-restore-token-virtual",
            (Self::Monitor, true) => "remote-desktop-restore-token",
            (Self::Virtual, true) => "remote-desktop-restore-token-virtual",
        }
    }
}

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

/// Restore tokens on disk, one file per [`TokenKind`].
#[derive(Debug, Clone)]
pub struct RestoreTokens {
    dir: PathBuf,
    /// Whether these are Remote Desktop portal tokens.
    remote_desktop: bool,
}

impl RestoreTokens {
    /// Tokens kept in `dir`.
    #[must_use]
    pub const fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            remote_desktop: false,
        }
    }

    /// The Remote Desktop portal's tokens in the same directory, kept apart
    /// from the screencast ones.
    #[must_use]
    pub const fn remote_desktop(mut self) -> Self {
        self.remote_desktop = true;
        self
    }

    /// Tokens kept in this user's state directory (see [`state_dir`]), or
    /// `None` when there is no home directory to keep them in.
    #[must_use]
    pub fn for_user() -> Option<Self> {
        state_dir(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME")).map(Self::new)
    }

    /// The file holding the token for `kind`.
    #[must_use]
    pub fn path(&self, kind: TokenKind) -> PathBuf {
        self.dir.join(kind.file_name(self.remote_desktop))
    }

    /// The saved token for `kind`, if there is a readable, non-empty one.
    #[must_use]
    pub fn load(&self, kind: TokenKind) -> Option<String> {
        let token = std::fs::read_to_string(self.path(kind)).ok()?;
        let token = token.trim();
        (!token.is_empty()).then(|| token.to_owned())
    }

    /// Saves `token` for `kind`, replacing the old one.
    ///
    /// The token lets anyone running as this user capture the screen without
    /// asking, so the file is readable by its owner only. It is written next
    /// to the old one and renamed over it, so a crash never leaves half a
    /// token behind.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Initialization`] if the directory or the file
    /// cannot be written.
    pub fn save(&self, kind: TokenKind, token: &str) -> Result<(), HostError> {
        let path = self.path(kind);
        let fail = |what: &str, at: &Path, e: std::io::Error| {
            HostError::Initialization(format!("could not {what} {}: {e}", at.display()))
        };
        std::fs::create_dir_all(&self.dir).map_err(|e| fail("create", &self.dir, e))?;
        let partial = path.with_extension("partial");
        let mut file = open_private(&partial).map_err(|e| fail("write", &partial, e))?;
        file.write_all(token.as_bytes())
            .and_then(|()| file.write_all(b"\n"))
            .and_then(|()| file.sync_all())
            .map_err(|e| fail("write", &partial, e))?;
        std::fs::rename(&partial, &path).map_err(|e| fail("replace", &path, e))
    }

    /// Deletes the token for `kind`, after the portal refused it.
    pub fn forget(&self, kind: TokenKind) {
        let _ = std::fs::remove_file(self.path(kind));
    }
}

/// Creates `path` for writing, truncated, readable and writable by its owner
/// only.
fn open_private(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;

    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir() -> PathBuf {
        std::env::temp_dir().join(format!("renderd-token-test-{}", uuid::Uuid::new_v4()))
    }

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

    #[test]
    fn test_saved_token_loads_back() {
        let dir = scratch_dir();
        let tokens = RestoreTokens::new(dir.clone());
        assert_eq!(tokens.load(TokenKind::Monitor), None);

        tokens.save(TokenKind::Monitor, "first").unwrap();
        tokens.save(TokenKind::Monitor, "second").unwrap();
        assert_eq!(tokens.load(TokenKind::Monitor).as_deref(), Some("second"));
        assert_eq!(
            tokens.path(TokenKind::Monitor),
            dir.join("portal-restore-token")
        );

        tokens.forget(TokenKind::Monitor);
        assert_eq!(tokens.load(TokenKind::Monitor), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_each_kind_keeps_its_own_token() {
        let dir = scratch_dir();
        let tokens = RestoreTokens::new(dir.clone());
        tokens.save(TokenKind::Monitor, "monitor").unwrap();
        tokens.save(TokenKind::Virtual, "virtual").unwrap();
        assert_eq!(tokens.load(TokenKind::Monitor).as_deref(), Some("monitor"));
        assert_eq!(tokens.load(TokenKind::Virtual).as_deref(), Some("virtual"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_token_file_is_private_and_blank_files_are_ignored() {
        use std::os::unix::fs::PermissionsExt;

        let dir = scratch_dir();
        let tokens = RestoreTokens::new(dir.clone());
        tokens.save(TokenKind::Virtual, "secret").unwrap();
        let mode = std::fs::metadata(tokens.path(TokenKind::Virtual))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        std::fs::write(tokens.path(TokenKind::Virtual), "  \n").unwrap();
        assert_eq!(tokens.load(TokenKind::Virtual), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_remote_desktop_tokens_are_kept_apart() {
        let dir = scratch_dir();
        let screen = RestoreTokens::new(dir.clone());
        let remote = screen.clone().remote_desktop();
        screen.save(TokenKind::Monitor, "screen").unwrap();
        remote.save(TokenKind::Monitor, "remote").unwrap();
        remote.save(TokenKind::Virtual, "remote-virtual").unwrap();
        assert_eq!(screen.load(TokenKind::Monitor).as_deref(), Some("screen"));
        assert_eq!(remote.load(TokenKind::Monitor).as_deref(), Some("remote"));
        assert_eq!(screen.load(TokenKind::Virtual), None);
        assert_eq!(
            remote.path(TokenKind::Virtual),
            dir.join("remote-desktop-restore-token-virtual")
        );
        remote.forget(TokenKind::Monitor);
        assert_eq!(screen.load(TokenKind::Monitor).as_deref(), Some("screen"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
