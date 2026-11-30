//! freedesktop Secret Service backend (GNOME Keyring, `KWallet`, `KeePassXC`) over D-Bus.

use std::collections::HashMap;

use secret_service::blocking::{Collection, SecretService};
use secret_service::EncryptionType;
use uuid::Uuid;
use zeroize::Zeroize;

use crate::entry::PairingEntry;
use crate::error::KeychainError;
use crate::store::KeychainStore;

/// Value of the `service` attribute on every item, matching the macOS service name.
const SERVICE_NAME: &str = "dev.renderd.pairing";

/// Content type recorded on stored secrets.
const CONTENT_TYPE: &str = "application/json";

/// [`KeychainStore`] backed by the freedesktop Secret Service.
///
/// Each pairing is one item in the default collection, labelled for the keyring UI and tagged
/// with the attributes `service = dev.renderd.pairing` and `account = <viewer id>`, which is
/// the same shape `secret-tool` and libsecret generic passwords use. The secret is the JSON
/// encoding of the [`PairingEntry`], as on macOS and Windows.
///
/// A connection is opened for every operation. Pairings are saved or looked up rarely, and
/// this way a keyring daemon that restarts or locks itself never leaves a stale handle.
#[derive(Debug, Default)]
pub struct SecretServiceKeychain;

impl SecretServiceKeychain {
    /// Creates a handle. No connection is made until an operation runs.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Returns true if a Secret Service with a usable default collection answers on D-Bus.
    ///
    /// Used to choose between this backend and the file store. It does not unlock anything,
    /// so it never shows a password prompt.
    #[must_use]
    pub fn is_available() -> bool {
        SecretService::connect(EncryptionType::Dh)
            .and_then(|ss| ss.get_default_collection().map(|_| ()))
            .is_ok()
    }
}

/// Maps a Secret Service error onto [`KeychainError::Platform`] with some context.
fn platform(what: &str, e: &secret_service::Error) -> KeychainError {
    KeychainError::Platform(format!("Secret Service: {what}: {e}"))
}

/// Opens the default collection and makes sure it is unlocked (this may prompt the user).
fn open_collection<'a>(ss: &'a SecretService<'a>) -> Result<Collection<'a>, KeychainError> {
    let collection = ss
        .get_default_collection()
        .map_err(|e| platform("no default collection", &e))?;
    collection
        .ensure_unlocked()
        .map_err(|e| platform("could not unlock the keyring", &e))?;
    Ok(collection)
}

/// Attributes that identify the item for one peer.
fn peer_attributes(account: &str) -> HashMap<&str, &str> {
    HashMap::from([("service", SERVICE_NAME), ("account", account)])
}

/// Parses a stored secret, wiping the raw bytes afterwards.
fn parse_secret(mut bytes: Vec<u8>) -> Result<PairingEntry, KeychainError> {
    let parsed = serde_json::from_slice::<PairingEntry>(&bytes).map_err(|e| {
        KeychainError::Serialization(format!("Failed to deserialize pairing entry: {e}"))
    });
    bytes.zeroize();
    parsed
}

impl KeychainStore for SecretServiceKeychain {
    fn save_pairing(&self, entry: &PairingEntry) -> Result<(), KeychainError> {
        let mut payload = serde_json::to_vec(entry).map_err(|e| {
            KeychainError::Serialization(format!("Failed to serialize pairing entry: {e}"))
        })?;

        let account = entry.viewer_id.to_string();
        let label = format!("Renderd pairing {account}");
        let result = SecretService::connect(EncryptionType::Dh)
            .map_err(|e| platform("connect failed", &e))
            .and_then(|ss| {
                let collection = open_collection(&ss)?;
                // `replace` swaps the item with the same attributes, so re-pairing a viewer
                // overwrites the old token instead of adding a second item.
                collection
                    .create_item(
                        &label,
                        peer_attributes(&account),
                        &payload,
                        true,
                        CONTENT_TYPE,
                    )
                    .map(|_| ())
                    .map_err(|e| platform("failed to save item", &e))
            });
        // The JSON embeds the secret pair token, so wipe this heap copy as the other
        // backends do.
        payload.zeroize();
        result
    }

    fn load_pairing(&self, peer_id: Uuid) -> Result<PairingEntry, KeychainError> {
        let account = peer_id.to_string();
        let ss = SecretService::connect(EncryptionType::Dh)
            .map_err(|e| platform("connect failed", &e))?;
        let collection = open_collection(&ss)?;
        let items = collection
            .search_items(peer_attributes(&account))
            .map_err(|e| platform("search failed", &e))?;
        let item = items
            .first()
            .ok_or_else(|| KeychainError::NotFound(account.clone()))?;
        let bytes = item
            .get_secret()
            .map_err(|e| platform("failed to read item", &e))?;
        parse_secret(bytes)
    }

    fn delete_pairing(&self, peer_id: Uuid) -> Result<(), KeychainError> {
        let account = peer_id.to_string();
        let ss = SecretService::connect(EncryptionType::Dh)
            .map_err(|e| platform("connect failed", &e))?;
        let collection = open_collection(&ss)?;
        let items = collection
            .search_items(peer_attributes(&account))
            .map_err(|e| platform("search failed", &e))?;
        if items.is_empty() {
            return Err(KeychainError::NotFound(account));
        }
        for item in items {
            item.delete()
                .map_err(|e| platform("failed to delete item", &e))?;
        }
        Ok(())
    }

    fn list_pairings(&self) -> Result<Vec<PairingEntry>, KeychainError> {
        let ss = SecretService::connect(EncryptionType::Dh)
            .map_err(|e| platform("connect failed", &e))?;
        let collection = open_collection(&ss)?;
        let items = collection
            .search_items(HashMap::from([("service", SERVICE_NAME)]))
            .map_err(|e| platform("search failed", &e))?;

        // An item that no longer parses is skipped, as the macOS backend does, so one bad
        // item cannot hide every other pairing.
        Ok(items
            .iter()
            .filter_map(|item| item.get_secret().ok())
            .filter_map(|bytes| parse_secret(bytes).ok())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_peer_attributes_match_secret_tool_shape() {
        let attrs = peer_attributes("abc");
        assert_eq!(attrs["service"], "dev.renderd.pairing");
        assert_eq!(attrs["account"], "abc");
        assert_eq!(attrs.len(), 2);
    }

    #[test]
    fn test_parse_secret_round_trip() {
        let entry = PairingEntry {
            host_id: Uuid::new_v4(),
            viewer_id: Uuid::new_v4(),
            pair_token: vec![1, 2, 3, 4],
            paired_at: 10,
            cert_expires_at: 20,
        };
        let bytes = serde_json::to_vec(&entry).unwrap();
        assert_eq!(parse_secret(bytes).unwrap(), entry);
    }

    #[test]
    fn test_parse_secret_rejects_garbage() {
        assert!(matches!(
            parse_secret(b"nope".to_vec()),
            Err(KeychainError::Serialization(_))
        ));
    }

    /// Full save, load, list and delete cycle against a real keyring.
    ///
    /// Needs a session D-Bus with an unlocked Secret Service (for example a desktop session,
    /// or `dbus-run-session` plus `gnome-keyring-daemon --unlock`). Run with
    /// `cargo test -p renderd-keychain -- --ignored`.
    #[test]
    #[ignore = "needs a running Secret Service on the session bus"]
    fn test_secret_service_round_trip() {
        let store = SecretServiceKeychain::new();
        let entry = PairingEntry {
            host_id: Uuid::new_v4(),
            viewer_id: Uuid::new_v4(),
            pair_token: vec![9; 32],
            paired_at: 1000,
            cert_expires_at: 2000,
        };

        store.save_pairing(&entry).unwrap();
        assert_eq!(store.load_pairing(entry.viewer_id).unwrap(), entry);
        assert!(store.list_pairings().unwrap().contains(&entry));

        store.delete_pairing(entry.viewer_id).unwrap();
        assert!(matches!(
            store.load_pairing(entry.viewer_id),
            Err(KeychainError::NotFound(_))
        ));
        assert!(matches!(
            store.delete_pairing(entry.viewer_id),
            Err(KeychainError::NotFound(_))
        ));
    }
}
