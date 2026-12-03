//! Stable host and viewer ids, kept in a small file per machine.
//!
//! A pairing (#139) is stored under the peer's id, so the id must survive a
//! restart. Each id lives in `<state dir>/<name>-id` as a UUID string:
//! `~/.config/renderd` on macOS and Linux (or `$XDG_CONFIG_HOME/renderd`),
//! `%APPDATA%\Renderd` on Windows.

use std::io;
use std::path::{Path, PathBuf};

use uuid::Uuid;

/// The directory that holds the id files.
#[must_use]
pub fn state_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("Renderd"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|p| p.join("renderd"))
    }
}

/// Loads the id called `name` (for example `"host"`) from the state
/// directory, creating and saving a new one the first time.
///
/// # Errors
/// An I/O error if there is no state directory or the file cannot be read
/// or written.
pub fn load_or_create_id(name: &str) -> io::Result<Uuid> {
    let dir = state_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home or APPDATA directory"))?;
    load_or_create_id_in(&dir, name)
}

/// [`load_or_create_id`] in a given directory.
///
/// # Errors
/// An I/O error if the file cannot be read or written.
pub fn load_or_create_id_in(dir: &Path, name: &str) -> io::Result<Uuid> {
    let path = dir.join(format!("{name}-id"));
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            if let Ok(id) = Uuid::parse_str(text.trim()) {
                return Ok(id);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::create_dir_all(dir)?;
    let id = Uuid::new_v4();
    std::fs::write(&path, format!("{id}\n"))?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_id_is_created_once_then_reused() {
        let dir = tempfile::tempdir().unwrap();
        let first = load_or_create_id_in(dir.path(), "viewer").unwrap();
        assert_eq!(load_or_create_id_in(dir.path(), "viewer").unwrap(), first);
        assert_ne!(load_or_create_id_in(dir.path(), "host").unwrap(), first);
    }

    #[test]
    fn test_corrupt_id_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("host-id"), "not a uuid").unwrap();
        let id = load_or_create_id_in(dir.path(), "host").unwrap();
        assert_eq!(load_or_create_id_in(dir.path(), "host").unwrap(), id);
    }
}
