//! `renderd-relay`: a self-hosted rendezvous server and UDP relay for
//! Renderd.
//!
//! The rendezvous server (from `renderd-rendezvous`) lets a host and a
//! viewer on different networks find each other. When no direct path works,
//! it offers this crate's [`Relay`]: a single UDP socket that pairs the two
//! sides by a random token and forwards their encrypted QUIC packets between
//! them. The relay never reads or answers packets, and the session stays
//! authenticated end to end by PIN pairing.

pub mod cert;
pub mod relay;

pub use cert::{load_or_create, load_pem, CertError, Identity};
pub use relay::{
    Relay, RelayHandle, RelayLimits, RelayStats, BIND_PACKET_LEN, DEFAULT_RELAY_PORT, TOKEN_LEN,
};
