//! Linux credential storage: the freedesktop Secret Service, or a private file as a fallback.

#![cfg(target_os = "linux")]

pub mod file;
pub mod secret;

use std::path::PathBuf;

use uuid::Uuid;

use crate::entry::PairingEntry;
use crate::error::KeychainError;
use crate::store::KeychainStore;

use file::FileKeychain;
use secret::SecretServiceKeychain;

/// The store a [`LinuxKeychain`] ended up using.
#[derive(Debug)]
enum Backend {
    SecretService(SecretServiceKeychain),
    File(FileKeychain),
    /// No Secret Service and no usable data directory; every operation reports why.
    Unavailable(String),
}

/// [`KeychainStore`] for Linux: the Secret Service when one is running, else a private file.
#[derive(Debug)]
pub struct LinuxKeychain {
    backend: Backend,
}

impl LinuxKeychain {
    /// Picks the best store available right now and logs which one it chose.
    ///
    /// The Secret Service is used when a keyring answers on the session bus. Otherwise (a
    /// headless server, a container, a minimal window manager) pairings are kept in
    /// `$XDG_DATA_HOME/renderd/pairings.json`, defaulting to `~/.local/share/renderd/`.
    #[must_use]
    pub fn new() -> Self {
        if SecretServiceKeychain::is_available() {
            tracing::info!("Credential store: freedesktop Secret Service");
            return Self {
                backend: Backend::SecretService(SecretServiceKeychain::new()),
            };
        }

        let Some(path) = file::default_path() else {
            tracing::error!(
                "No Secret Service available and neither XDG_DATA_HOME nor HOME is set; \
                 pairings cannot be stored"
            );
            return Self {
                backend: Backend::Unavailable(
                    "no Secret Service, and no data directory (XDG_DATA_HOME or HOME)".to_string(),
                ),
            };
        };

        tracing::warn!(
            path = %path.display(),
            "No Secret Service available; storing pairings in a file readable only by this user"
        );
        Self::with_file_store(path)
    }

    /// Uses the file store at `path`, skipping the Secret Service check.
    #[must_use]
    pub fn with_file_store(path: impl Into<PathBuf>) -> Self {
        Self {
            backend: Backend::File(FileKeychain::new(path)),
        }
    }

    /// Short name of the active backend, for diagnostics and logs.
    #[must_use]
    pub const fn backend_name(&self) -> &'static str {
        match self.backend {
            Backend::SecretService(_) => "secret-service",
            Backend::File(_) => "file",
            Backend::Unavailable(_) => "unavailable",
        }
    }

    fn store(&self) -> Result<&dyn KeychainStore, KeychainError> {
        match &self.backend {
            Backend::SecretService(s) => Ok(s),
            Backend::File(f) => Ok(f),
            Backend::Unavailable(why) => Err(KeychainError::Platform(why.clone())),
        }
    }
}

impl Default for LinuxKeychain {
    fn default() -> Self {
        Self::new()
    }
}

impl KeychainStore for LinuxKeychain {
    fn save_pairing(&self, entry: &PairingEntry) -> Result<(), KeychainError> {
        self.store()?.save_pairing(entry)
    }

    fn load_pairing(&self, peer_id: Uuid) -> Result<PairingEntry, KeychainError> {
        self.store()?.load_pairing(peer_id)
    }

    fn delete_pairing(&self, peer_id: Uuid) -> Result<(), KeychainError> {
        self.store()?.delete_pairing(peer_id)
    }

    fn list_pairings(&self) -> Result<Vec<PairingEntry>, KeychainError> {
        self.store()?.list_pairings()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_file_store_backend_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let kc = LinuxKeychain::with_file_store(dir.path().join("renderd/pairings.json"));
        assert_eq!(kc.backend_name(), "file");

        let entry = PairingEntry {
            host_id: Uuid::new_v4(),
            viewer_id: Uuid::new_v4(),
            pair_token: vec![5; 32],
            paired_at: 1,
            cert_expires_at: 2,
        };
        kc.save_pairing(&entry).unwrap();
        assert_eq!(kc.load_pairing(entry.viewer_id).unwrap(), entry);
        assert_eq!(kc.list_pairings().unwrap(), vec![entry.clone()]);
        kc.delete_pairing(entry.viewer_id).unwrap();
        assert!(matches!(
            kc.load_pairing(entry.viewer_id),
            Err(KeychainError::NotFound(_))
        ));
    }

    #[test]
    fn test_unavailable_backend_reports_platform_error() {
        let kc = LinuxKeychain {
            backend: Backend::Unavailable("nowhere to store".to_string()),
        };
        assert_eq!(kc.backend_name(), "unavailable");
        assert!(matches!(
            kc.list_pairings(),
            Err(KeychainError::Platform(m)) if m.contains("nowhere")
        ));
        assert!(matches!(
            kc.load_pairing(Uuid::new_v4()),
            Err(KeychainError::Platform(_))
        ));
    }
}
