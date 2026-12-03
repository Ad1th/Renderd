//! Optional viewer authentication for the host (#139).
//!
//! With `require_pairing = true`, [`HostAuthenticator`] backs the stream 0
//! exchange in [`renderd_net::auth`]: it looks up pair tokens in the
//! [`DeviceRegistry`], shows the PIN through a callback, and runs the PIN
//! lockout through the [`PairingHandler`].

use std::sync::Arc;

use renderd_net::auth::{HostAuthBackend, PinRefusal};
use renderd_proto::types::{HostId, ViewerId};
use uuid::Uuid;

use crate::session::devices::DeviceRegistry;
use crate::session::pairing::{PairingError, PairingHandler};

/// Called with each new PIN when an unpaired viewer needs one, and with
/// `None` once it is used, so the UI can stop showing it.
pub type ShowPin = Arc<dyn Fn(Option<&str>) + Send + Sync>;

/// Host side of viewer authentication.
#[derive(Clone)]
pub struct HostAuthenticator {
    host_id: HostId,
    registry: DeviceRegistry,
    pairing: PairingHandler,
    show_pin: ShowPin,
}

impl std::fmt::Debug for HostAuthenticator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostAuthenticator")
            .field("host_id", &self.host_id)
            .finish_non_exhaustive()
    }
}

impl HostAuthenticator {
    /// Creates an authenticator for the host `host_id`.
    #[must_use]
    pub fn new(
        host_id: HostId,
        registry: DeviceRegistry,
        pairing: PairingHandler,
        show_pin: ShowPin,
    ) -> Self {
        Self {
            host_id,
            registry,
            pairing,
            show_pin,
        }
    }

    /// This host's stable id.
    #[must_use]
    pub const fn host_id(&self) -> HostId {
        self.host_id
    }
}

impl HostAuthBackend for HostAuthenticator {
    fn pair_token(&self, viewer_id: Uuid) -> Result<Option<Vec<u8>>, String> {
        // An entry that cannot be read (corrupt, or an older format) counts
        // as no pairing, so the viewer can pair again with the PIN instead
        // of being locked out until someone deletes it by hand.
        match self.registry.get(ViewerId(viewer_id)) {
            Ok(entry) => Ok(entry.map(|e| e.pair_token.clone())),
            Err(e) => {
                tracing::warn!(%viewer_id, "Treating an unreadable pairing as unpaired: {e}");
                Ok(None)
            }
        }
    }

    fn show_pin(&self) -> Result<(), String> {
        let (pin, new) = self
            .pairing
            .current_or_new_pin()
            .map_err(|e| e.to_string())?;
        if new {
            (self.show_pin)(Some(&pin));
        }
        Ok(())
    }

    fn begin_attempt(&self) -> Result<String, PinRefusal> {
        self.pairing.begin_attempt().map_err(|e| match e {
            PairingError::LockedOut { seconds, .. } => PinRefusal::LockedOut(seconds),
            PairingError::NoPinActive | PairingError::PinExpired => PinRefusal::NoPin,
            other => PinRefusal::Other(other.to_string()),
        })
    }

    fn finish_attempt(&self, viewer_id: Uuid, pair_token: Vec<u8>) -> Result<(), String> {
        self.pairing
            .finish_attempt(self.host_id, ViewerId(viewer_id), pair_token)
            .map_err(|e| e.to_string())?;
        (self.show_pin)(None);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use renderd_keychain::{KeychainError, KeychainStore, MockKeychain, PairingEntry};
    use std::sync::Mutex;

    fn authenticator(keychain: Arc<dyn KeychainStore>, show_pin: ShowPin) -> HostAuthenticator {
        HostAuthenticator::new(
            HostId(Uuid::new_v4()),
            DeviceRegistry::new(keychain.clone()),
            PairingHandler::new(keychain),
            show_pin,
        )
    }

    #[test]
    fn test_backend_pairs_and_finds_the_token() {
        let shown = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let sink = shown.clone();
        let auth = authenticator(
            Arc::new(MockKeychain::new()),
            Arc::new(move |pin: Option<&str>| sink.lock().unwrap().push(pin.map(str::to_string))),
        );
        let viewer = Uuid::new_v4();
        assert_eq!(auth.pair_token(viewer), Ok(None));
        assert_eq!(auth.begin_attempt(), Err(PinRefusal::NoPin));

        auth.show_pin().unwrap();
        auth.show_pin().unwrap();
        assert_eq!(shown.lock().unwrap().len(), 1, "each PIN is announced once");
        let pin = shown.lock().unwrap()[0].clone().unwrap();
        assert_eq!(auth.begin_attempt(), Ok(pin));
        auth.finish_attempt(viewer, vec![5; 32]).unwrap();
        assert_eq!(auth.pair_token(viewer), Ok(Some(vec![5; 32])));
        assert_eq!(
            shown.lock().unwrap().last(),
            Some(&None),
            "UI clears the used PIN"
        );
    }

    /// A store whose entries cannot be read, like a corrupt credential.
    struct Corrupt;

    impl KeychainStore for Corrupt {
        fn save_pairing(&self, _: &PairingEntry) -> Result<(), KeychainError> {
            Ok(())
        }
        fn load_pairing(&self, _: Uuid) -> Result<PairingEntry, KeychainError> {
            Err(KeychainError::Serialization("bad blob".to_string()))
        }
        fn delete_pairing(&self, _: Uuid) -> Result<(), KeychainError> {
            Ok(())
        }
        fn list_pairings(&self) -> Result<Vec<PairingEntry>, KeychainError> {
            Ok(vec![])
        }
    }

    #[test]
    fn test_unreadable_entry_counts_as_unpaired() {
        let auth = authenticator(Arc::new(Corrupt), Arc::new(|_: Option<&str>| {}));
        assert_eq!(auth.pair_token(Uuid::new_v4()), Ok(None));
    }
}
