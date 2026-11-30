//! File-backed credential store for Linux systems with no Secret Service.
//!
//! Headless hosts (servers, containers, minimal desktops) often run no keyring daemon. This
//! store keeps the pairings in one JSON file under the XDG data directory instead. It is
//! weaker than a keyring, since the secret is protected only by file permissions, so the
//! file is created with mode 0600 inside a directory with mode 0700.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroize;

use crate::entry::PairingEntry;
use crate::error::KeychainError;
use crate::store::KeychainStore;

/// File name of the store inside the `renderd` data directory.
const FILE_NAME: &str = "pairings.json";

/// Current on-disk format version.
const FORMAT_VERSION: u32 = 1;

/// Distinguishes temp files written by several threads of one process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// On-disk document: a version tag plus every stored pairing.
#[derive(Serialize, Deserialize)]
struct StoreFile {
    version: u32,
    pairings: Vec<PairingEntry>,
}

/// [`KeychainStore`] that keeps pairings in a JSON file with owner-only permissions.
///
/// Entries are keyed by viewer id, the same as the other backends, and every write replaces
/// the whole file atomically (temp file plus rename) so a crash never leaves a half-written
/// store. An internal lock serialises access within one process. Two separate processes
/// writing at the same instant could lose one update, which is acceptable for a store that
/// changes only when a device is paired or revoked.
#[derive(Debug)]
pub struct FileKeychain {
    path: PathBuf,
    lock: Mutex<()>,
}

impl FileKeychain {
    /// Creates a store that keeps its data in the file at `path`.
    ///
    /// Nothing is created on disk until the first write.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            lock: Mutex::new(()),
        }
    }

    /// Returns the path of the backing file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, ()>, KeychainError> {
        self.lock
            .lock()
            .map_err(|_| KeychainError::Platform("Lock poisoned".to_string()))
    }

    /// Reads and parses the store. A missing file is an empty store.
    fn read_all(&self) -> Result<Vec<PairingEntry>, KeychainError> {
        let mut bytes = Vec::new();
        match File::open(&self.path) {
            Ok(mut f) => {
                f.read_to_end(&mut bytes).map_err(|e| {
                    KeychainError::Platform(format!("Failed to read {}: {e}", self.path.display()))
                })?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => {
                return Err(KeychainError::Platform(format!(
                    "Failed to open {}: {e}",
                    self.path.display()
                )))
            }
        }

        let parsed = serde_json::from_slice::<StoreFile>(&bytes).map_err(|e| {
            KeychainError::Serialization(format!("Failed to parse {}: {e}", self.path.display()))
        });
        bytes.zeroize();
        Ok(parsed?.pairings)
    }

    /// Atomically replaces the store with `pairings`.
    fn write_all(&self, pairings: Vec<PairingEntry>) -> Result<(), KeychainError> {
        let dir = self.path.parent().ok_or_else(|| {
            KeychainError::Platform(format!("{} has no parent directory", self.path.display()))
        })?;
        ensure_private_dir(dir)?;

        let doc = StoreFile {
            version: FORMAT_VERSION,
            pairings,
        };
        let mut payload = serde_json::to_vec_pretty(&doc).map_err(|e| {
            KeychainError::Serialization(format!("Failed to serialize pairings: {e}"))
        })?;
        let result = self.replace_file(dir, &payload);
        // The JSON embeds every pair token, so wipe this heap copy once it is on disk.
        payload.zeroize();
        result
    }

    /// Writes `payload` to a fresh 0600 temp file next to the store, then renames it over.
    fn replace_file(&self, dir: &Path, payload: &[u8]) -> Result<(), KeychainError> {
        let tmp = dir.join(format!(
            ".{FILE_NAME}.tmp-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let io_err = |what: &str, e: std::io::Error| {
            KeychainError::Platform(format!("Failed to {what} {}: {e}", tmp.display()))
        };

        let written = (|| {
            // `create_new` refuses to follow a pre-placed file or symlink at the temp path.
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)
                .map_err(|e| io_err("create", e))?;
            f.write_all(payload).map_err(|e| io_err("write", e))?;
            f.sync_all().map_err(|e| io_err("sync", e))?;
            fs::rename(&tmp, &self.path).map_err(|e| {
                KeychainError::Platform(format!(
                    "Failed to move {} to {}: {e}",
                    tmp.display(),
                    self.path.display()
                ))
            })
        })();

        if written.is_err() {
            let _ = fs::remove_file(&tmp);
            return written;
        }
        // Persist the rename itself; best effort, since the data is already durable.
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    }
}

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

/// Creates `dir` (and parents) with mode 0700 and tightens it if it already exists looser.
fn ensure_private_dir(dir: &Path) -> Result<(), KeychainError> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| KeychainError::Platform(format!("Failed to create {}: {e}", dir.display())))?;

    let meta = fs::metadata(dir)
        .map_err(|e| KeychainError::Platform(format!("Failed to stat {}: {e}", dir.display())))?;
    if meta.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|e| {
            KeychainError::Platform(format!("Failed to restrict {}: {e}", dir.display()))
        })?;
    }
    Ok(())
}

impl KeychainStore for FileKeychain {
    fn save_pairing(&self, entry: &PairingEntry) -> Result<(), KeychainError> {
        let _guard = self.lock()?;
        let mut pairings = self.read_all()?;
        pairings.retain(|e| e.viewer_id != entry.viewer_id);
        pairings.push(entry.clone());
        self.write_all(pairings)
    }

    fn load_pairing(&self, peer_id: Uuid) -> Result<PairingEntry, KeychainError> {
        let _guard = self.lock()?;
        self.read_all()?
            .into_iter()
            .find(|e| e.viewer_id == peer_id)
            .ok_or_else(|| KeychainError::NotFound(peer_id.to_string()))
    }

    fn delete_pairing(&self, peer_id: Uuid) -> Result<(), KeychainError> {
        let _guard = self.lock()?;
        let mut pairings = self.read_all()?;
        let before = pairings.len();
        pairings.retain(|e| e.viewer_id != peer_id);
        if pairings.len() == before {
            return Err(KeychainError::NotFound(peer_id.to_string()));
        }
        self.write_all(pairings)
    }

    fn list_pairings(&self) -> Result<Vec<PairingEntry>, KeychainError> {
        let _guard = self.lock()?;
        self.read_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(viewer_id: Uuid, token: u8) -> PairingEntry {
        PairingEntry {
            host_id: Uuid::new_v4(),
            viewer_id,
            pair_token: vec![token; 32],
            paired_at: 1000,
            cert_expires_at: 2000,
        }
    }

    fn store_in(dir: &tempfile::TempDir) -> FileKeychain {
        FileKeychain::new(dir.path().join("renderd").join(FILE_NAME))
    }

    #[test]
    fn test_save_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        let e = entry(Uuid::new_v4(), 7);

        store.save_pairing(&e).unwrap();
        assert_eq!(store.load_pairing(e.viewer_id).unwrap(), e);
    }

    #[test]
    fn test_load_missing_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);

        // Neither the file nor its directory exist yet.
        let err = store.load_pairing(Uuid::new_v4());
        assert!(matches!(err, Err(KeychainError::NotFound(_))));
        assert_eq!(store.list_pairings().unwrap(), Vec::<PairingEntry>::new());
    }

    #[test]
    fn test_save_replaces_entry_with_same_viewer() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        let id = Uuid::new_v4();

        store.save_pairing(&entry(id, 1)).unwrap();
        store.save_pairing(&entry(id, 2)).unwrap();

        let all = store.list_pairings().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].pair_token, vec![2; 32]);
    }

    #[test]
    fn test_list_returns_all_entries() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        let a = entry(Uuid::new_v4(), 1);
        let b = entry(Uuid::new_v4(), 2);
        store.save_pairing(&a).unwrap();
        store.save_pairing(&b).unwrap();

        let all = store.list_pairings().unwrap();
        assert_eq!(all.len(), 2);
        assert!(all.contains(&a) && all.contains(&b));
    }

    #[test]
    fn test_delete_removes_and_reports_missing() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        let e = entry(Uuid::new_v4(), 3);
        store.save_pairing(&e).unwrap();

        store.delete_pairing(e.viewer_id).unwrap();
        assert!(matches!(
            store.load_pairing(e.viewer_id),
            Err(KeychainError::NotFound(_))
        ));
        assert!(matches!(
            store.delete_pairing(e.viewer_id),
            Err(KeychainError::NotFound(_))
        ));
    }

    #[test]
    fn test_data_survives_a_new_instance() {
        let dir = tempfile::tempdir().unwrap();
        let e = entry(Uuid::new_v4(), 9);
        store_in(&dir).save_pairing(&e).unwrap();

        assert_eq!(store_in(&dir).load_pairing(e.viewer_id).unwrap(), e);
    }

    #[test]
    fn test_file_and_directory_modes_are_private() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        store.save_pairing(&entry(Uuid::new_v4(), 1)).unwrap();

        let file_mode = fs::metadata(store.path()).unwrap().permissions().mode();
        let dir_mode = fs::metadata(store.path().parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(file_mode & 0o777, 0o600);
        assert_eq!(dir_mode & 0o777, 0o700);
    }

    #[test]
    fn test_loose_directory_is_tightened() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        let data_dir = store.path().parent().unwrap().to_path_buf();
        fs::create_dir_all(&data_dir).unwrap();
        fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o755)).unwrap();

        store.save_pairing(&entry(Uuid::new_v4(), 1)).unwrap();
        let mode = fs::metadata(&data_dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn test_no_temp_files_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        for i in 0..3 {
            store.save_pairing(&entry(Uuid::new_v4(), i)).unwrap();
        }

        let names: Vec<_> = fs::read_dir(store.path().parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from(FILE_NAME)]);
    }

    #[test]
    fn test_corrupt_file_is_a_serialization_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        fs::create_dir_all(store.path().parent().unwrap()).unwrap();
        fs::write(store.path(), b"not json").unwrap();

        assert!(matches!(
            store.list_pairings(),
            Err(KeychainError::Serialization(_))
        ));
        // A failed parse must not overwrite what is on disk.
        assert!(matches!(
            store.save_pairing(&entry(Uuid::new_v4(), 1)),
            Err(KeychainError::Serialization(_))
        ));
        assert_eq!(fs::read(store.path()).unwrap(), b"not json");
    }

    #[test]
    fn test_concurrent_saves_keep_every_entry() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(store_in(&dir));
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let store = std::sync::Arc::clone(&store);
                std::thread::spawn(move || store.save_pairing(&entry(Uuid::new_v4(), i)).unwrap())
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(store.list_pairings().unwrap().len(), 8);
    }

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
