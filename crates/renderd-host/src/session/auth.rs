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

/// Called with the PIN whenever an unpaired viewer needs one.
pub type ShowPin = Arc<dyn Fn(&str) + Send + Sync>;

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
        self.registry
            .get(ViewerId(viewer_id))
            .map(|entry| entry.map(|e| e.pair_token.clone()))
            .map_err(|e| e.to_string())
    }

    fn show_pin(&self) -> Result<(), String> {
        let pin = self
            .pairing
            .current_or_new_pin()
            .map_err(|e| e.to_string())?;
        (self.show_pin)(&pin);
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
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use renderd_keychain::MockKeychain;
    use std::sync::Mutex;

    #[test]
    fn test_backend_pairs_and_finds_the_token() {
        let keychain = Arc::new(MockKeychain::new());
        let shown = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = shown.clone();
        let auth = HostAuthenticator::new(
            HostId(Uuid::new_v4()),
            DeviceRegistry::new(keychain.clone()),
            PairingHandler::new(keychain),
            Arc::new(move |pin: &str| sink.lock().unwrap().push(pin.to_string())),
        );
        let viewer = Uuid::new_v4();
        assert_eq!(auth.pair_token(viewer), Ok(None));
        assert_eq!(auth.begin_attempt(), Err(PinRefusal::NoPin));

        auth.show_pin().unwrap();
        let pin = shown.lock().unwrap()[0].clone();
        assert_eq!(auth.begin_attempt(), Ok(pin));
        auth.finish_attempt(viewer, vec![5; 32]).unwrap();
        assert_eq!(auth.pair_token(viewer), Ok(Some(vec![5; 32])));
    }
}
