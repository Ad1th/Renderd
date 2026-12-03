//! The viewer's side of optional host authentication (#139).

use std::sync::{Arc, Mutex, PoisonError};

use renderd_keychain::{KeychainStore, PairingEntry};
use renderd_net::auth::ViewerAuthBackend;
use uuid::Uuid;

/// Pair tokens for hosts this viewer has paired with, plus the PIN the user
/// gave on the command line.
pub struct ViewerCredentials {
    viewer_id: Uuid,
    keychain: Arc<dyn KeychainStore>,
    pin: Mutex<Option<String>>,
}

impl std::fmt::Debug for ViewerCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViewerCredentials")
            .field("viewer_id", &self.viewer_id)
            .finish_non_exhaustive()
    }
}

impl ViewerCredentials {
    /// Creates the credentials for `viewer_id`.
    #[must_use]
    pub fn new(viewer_id: Uuid, keychain: Arc<dyn KeychainStore>, pin: Option<String>) -> Self {
        Self {
            viewer_id,
            keychain,
            pin: Mutex::new(pin.filter(|p| !p.trim().is_empty())),
        }
    }

    /// The credential store key for the pairing with `host_id`.
    ///
    /// The store is keyed by one peer id. A host keys its entries by viewer
    /// id; the viewer keys its own by a name made from the host and viewer
    /// ids, so it can hold one pairing per host and never clashes with host
    /// entries on the same machine.
    fn key(&self, host_id: Uuid) -> Uuid {
        Uuid::new_v5(&host_id, self.viewer_id.as_bytes())
    }
}

impl ViewerAuthBackend for ViewerCredentials {
    fn pair_token(&self, host_id: Uuid) -> Option<Vec<u8>> {
        self.keychain
            .load_pairing(self.key(host_id))
            .ok()
            .filter(|e| e.host_id == host_id)
            .map(|e| e.pair_token.clone())
    }

    /// The PIN is handed out once. A wrong PIN is not retried on every
    /// reconnect, which would only run the host into its lockout.
    fn pin(&self) -> Option<String> {
        self.pin
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn save_pair_token(&self, host_id: Uuid, pair_token: Vec<u8>) -> Result<(), String> {
        let entry = PairingEntry {
            host_id,
            viewer_id: self.key(host_id),
            pair_token,
            paired_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            cert_expires_at: u64::MAX,
        };
        self.keychain
            .save_pairing(&entry)
            .map_err(|e| e.to_string())?;
        tracing::info!(host_id = %host_id, "Paired with host; pair token stored");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use renderd_keychain::MockKeychain;

    #[test]
    fn test_tokens_are_kept_per_host_and_pin_is_single_use() {
        let creds = ViewerCredentials::new(
            Uuid::new_v4(),
            Arc::new(MockKeychain::new()),
            Some("123456".to_string()),
        );
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        creds.save_pair_token(a, vec![1; 32]).unwrap();
        creds.save_pair_token(b, vec![2; 32]).unwrap();
        assert_eq!(creds.pair_token(a), Some(vec![1; 32]));
        assert_eq!(creds.pair_token(b), Some(vec![2; 32]));
        assert_eq!(creds.pair_token(Uuid::new_v4()), None);

        assert_eq!(creds.pin().as_deref(), Some("123456"));
        assert_eq!(creds.pin(), None);
    }

    #[test]
    fn test_blank_pin_is_no_pin() {
        let creds = ViewerCredentials::new(
            Uuid::new_v4(),
            Arc::new(MockKeychain::new()),
            Some(" ".into()),
        );
        assert_eq!(creds.pin(), None);
    }
}
