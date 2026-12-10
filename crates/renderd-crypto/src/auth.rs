//! Viewer authentication on the control stream (#139).
//!
//! Two exchanges run inside the QUIC connection's TLS session:
//!
//! - **Pairing**, the first time a viewer meets a host. Both sides run SPAKE2
//!   with the 6-digit PIN the host shows. A wrong PIN gives the other side
//!   nothing it can guess against offline, unlike a hash of the PIN. Each
//!   side then proves it holds the same key, and both keep a 32-byte pair
//!   token derived from it.
//! - **Proof**, on every later connection. The viewer sends an HMAC of the
//!   pair token, so the token itself never crosses the network.
//!
//! Both bind to [`Binding`]: the host and viewer ids and a value exported from
//! this TLS session. A proof or confirmation taken from one connection is
//! useless on any other, and a relay that terminates TLS on both sides sees
//! two different exported values, so it cannot pass either one along.

use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use subtle::ConstantTimeEq;
use uuid::Uuid;
use zeroize::Zeroize;

use crate::PairToken;

/// Label for the TLS keying material exporter (RFC 8446 §7.5).
pub const EXPORTER_LABEL: &[u8] = b"EXPORTER-renderd-auth-v1";

/// Length of the exported keying material.
pub const EXPORTER_LEN: usize = 32;

/// What every pairing message and proof is tied to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    /// The host's stable id.
    pub host_id: Uuid,
    /// The viewer's stable id.
    pub viewer_id: Uuid,
    /// Keying material exported from this connection's TLS session.
    pub exporter: [u8; EXPORTER_LEN],
}

impl Binding {
    fn bytes(&self, label: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(label.len() + 16 + 16 + EXPORTER_LEN);
        out.extend_from_slice(label);
        out.extend_from_slice(self.host_id.as_bytes());
        out.extend_from_slice(self.viewer_id.as_bytes());
        out.extend_from_slice(&self.exporter);
        out
    }
}

/// Why an authentication step failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    /// The peer's SPAKE2 message was malformed.
    #[error("malformed pairing message")]
    BadMessage,
    /// The peer did not derive the same key: the PIN differs, or the
    /// connection is being relayed.
    #[error("pairing confirmation did not match")]
    Mismatch,
}

type HmacSha256 = Hmac<Sha256>;

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC takes keys of any length");
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

/// One side of a PIN pairing exchange, started but not yet finished.
pub struct PairingExchange {
    state: Spake2<Ed25519Group>,
    binding: Binding,
}

impl std::fmt::Debug for PairingExchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingExchange")
            .field("binding", &self.binding)
            .finish_non_exhaustive()
    }
}

/// The key both sides hold after a successful SPAKE2 run.
pub struct PairingKey {
    key: [u8; 32],
    binding: Binding,
}

impl std::fmt::Debug for PairingKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingKey").finish_non_exhaustive()
    }
}

impl Drop for PairingKey {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

impl PairingExchange {
    /// Starts a pairing exchange with `pin`. Returns the state and the
    /// message to send to the peer.
    #[must_use]
    pub fn start(pin: &str, binding: Binding) -> (Self, Vec<u8>) {
        let identity = binding.bytes(b"renderd/pair/v1");
        let (state, msg) = Spake2::<Ed25519Group>::start_symmetric(
            &Password::new(pin.as_bytes()),
            &Identity::new(&identity),
        );
        (Self { state, binding }, msg)
    }

    /// Finishes the exchange with the peer's message.
    ///
    /// A wrong PIN does not fail here: both sides just hold different keys,
    /// which the confirmation step finds.
    ///
    /// # Errors
    /// [`AuthError::BadMessage`] if `peer_msg` is malformed.
    ///
    /// # Panics
    /// Cannot panic: 32 bytes is always a valid HKDF-SHA256 output length.
    pub fn finish(self, peer_msg: &[u8]) -> Result<PairingKey, AuthError> {
        let mut key_bytes = self
            .state
            .finish(peer_msg)
            .map_err(|_| AuthError::BadMessage)?;
        let hk = Hkdf::<Sha256>::new(None, &key_bytes);
        key_bytes.zeroize();
        let mut key = [0u8; 32];
        hk.expand(b"renderd/pair-key/v1", &mut key)
            .expect("32 bytes is a valid HKDF-SHA256 length");
        Ok(PairingKey {
            key,
            binding: self.binding,
        })
    }
}

impl PairingKey {
    /// The host's key confirmation, sent to the viewer.
    #[must_use]
    pub fn host_confirmation(&self) -> [u8; 32] {
        hmac(
            &self.key,
            &[&self.binding.bytes(b"renderd/confirm/host/v1")],
        )
    }

    /// The viewer's key confirmation, sent to the host.
    #[must_use]
    pub fn viewer_confirmation(&self) -> [u8; 32] {
        hmac(
            &self.key,
            &[&self.binding.bytes(b"renderd/confirm/viewer/v1")],
        )
    }

    /// Checks the host's confirmation (viewer side).
    ///
    /// # Errors
    /// [`AuthError::Mismatch`] if it does not match.
    pub fn verify_host(&self, confirmation: &[u8]) -> Result<(), AuthError> {
        if ct_eq(confirmation, &self.host_confirmation()) {
            Ok(())
        } else {
            Err(AuthError::Mismatch)
        }
    }

    /// Checks the viewer's confirmation (host side).
    ///
    /// # Errors
    /// [`AuthError::Mismatch`] if it does not match.
    pub fn verify_viewer(&self, confirmation: &[u8]) -> Result<(), AuthError> {
        if ct_eq(confirmation, &self.viewer_confirmation()) {
            Ok(())
        } else {
            Err(AuthError::Mismatch)
        }
    }

    /// The long-term pair token both sides store after a confirmed pairing.
    ///
    /// It does not depend on the TLS exporter, so it works on later
    /// connections.
    ///
    /// # Panics
    /// Cannot panic: 32 bytes is always a valid HKDF-SHA256 output length.
    #[must_use]
    pub fn pair_token(&self) -> PairToken {
        let hk = Hkdf::<Sha256>::new(None, &self.key);
        let info = format!(
            "renderd/pair-token/v1:{}:{}",
            self.binding.host_id, self.binding.viewer_id
        );
        let mut okm = [0u8; 32];
        hk.expand(info.as_bytes(), &mut okm)
            .expect("32 bytes is a valid HKDF-SHA256 length");
        PairToken(okm)
    }
}

/// The proof a paired viewer sends on a later connection.
#[must_use]
pub fn connection_proof(token: &[u8], binding: &Binding) -> [u8; 32] {
    hmac(token, &[&binding.bytes(b"renderd/proof/v1")])
}

/// Checks a viewer's connection proof against the stored pair token.
#[must_use]
pub fn verify_connection_proof(token: &[u8], binding: &Binding, proof: &[u8]) -> bool {
    ct_eq(proof, &connection_proof(token, binding))
}

/// The proof a host sends back after accepting a paired viewer's proof.
///
/// It tells the viewer it reached the host it paired with and not a relay or
/// a rendezvous server posing as it. It uses its own label, so a viewer
/// proof cannot be echoed back as a host proof.
#[must_use]
pub fn host_connection_proof(token: &[u8], binding: &Binding) -> [u8; 32] {
    hmac(token, &[&binding.bytes(b"renderd/host-proof/v1")])
}

/// Checks a host's connection proof against the stored pair token.
#[must_use]
pub fn verify_host_connection_proof(token: &[u8], binding: &Binding, proof: &[u8]) -> bool {
    ct_eq(proof, &host_connection_proof(token, binding))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(byte: u8) -> Binding {
        Binding {
            host_id: Uuid::from_u128(1),
            viewer_id: Uuid::from_u128(2),
            exporter: [byte; EXPORTER_LEN],
        }
    }

    fn run(host_pin: &str, viewer_pin: &str, hb: Binding, vb: Binding) -> (PairingKey, PairingKey) {
        let (v, v_msg) = PairingExchange::start(viewer_pin, vb);
        let (h, h_msg) = PairingExchange::start(host_pin, hb);
        (h.finish(&v_msg).unwrap(), v.finish(&h_msg).unwrap())
    }

    #[test]
    fn test_same_pin_pairs_and_tokens_match() {
        let (h, v) = run("123456", "123456", binding(7), binding(7));
        v.verify_host(&h.host_confirmation()).unwrap();
        h.verify_viewer(&v.viewer_confirmation()).unwrap();
        assert_eq!(h.pair_token(), v.pair_token());
    }

    #[test]
    fn test_wrong_pin_fails_confirmation() {
        let (h, v) = run("123456", "123457", binding(7), binding(7));
        assert_eq!(
            v.verify_host(&h.host_confirmation()),
            Err(AuthError::Mismatch)
        );
        assert_eq!(
            h.verify_viewer(&v.viewer_confirmation()),
            Err(AuthError::Mismatch)
        );
        assert_ne!(h.pair_token(), v.pair_token());
    }

    /// A relay that terminates TLS on both sides exports different values,
    /// so even with the right PIN the two ends do not agree.
    #[test]
    fn test_relayed_connection_fails_confirmation() {
        let (h, v) = run("123456", "123456", binding(7), binding(8));
        assert_eq!(
            v.verify_host(&h.host_confirmation()),
            Err(AuthError::Mismatch)
        );
    }

    #[test]
    fn test_viewer_confirmation_is_not_the_host_one() {
        let (h, _) = run("123456", "123456", binding(7), binding(7));
        assert_ne!(h.host_confirmation(), h.viewer_confirmation());
        assert_eq!(
            h.verify_viewer(&h.host_confirmation()),
            Err(AuthError::Mismatch)
        );
    }

    #[test]
    fn test_malformed_message_is_rejected() {
        let (h, _) = PairingExchange::start("123456", binding(7));
        assert_eq!(h.finish(b"short").unwrap_err(), AuthError::BadMessage);
    }

    #[test]
    fn test_connection_proof_is_bound_to_token_and_connection() {
        let token = [9u8; 32];
        let proof = connection_proof(&token, &binding(1));
        assert!(verify_connection_proof(&token, &binding(1), &proof));
        assert!(!verify_connection_proof(&token, &binding(2), &proof));
        assert!(!verify_connection_proof(&[8u8; 32], &binding(1), &proof));
        assert!(!verify_connection_proof(&token, &binding(1), &proof[..31]));
        let host_proof = host_connection_proof(&token, &binding(1));
        assert_ne!(host_proof, proof);
        assert!(verify_host_connection_proof(
            &token,
            &binding(1),
            &host_proof
        ));
        assert!(!verify_host_connection_proof(&token, &binding(1), &proof));
        assert!(!verify_host_connection_proof(
            &token,
            &binding(2),
            &host_proof
        ));
    }
}
