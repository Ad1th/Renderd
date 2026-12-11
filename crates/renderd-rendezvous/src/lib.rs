//! Rendezvous for Renderd: lets a host and a viewer on different networks
//! find each other without a VPN.
//!
//! A host keeps one QUIC connection open to a rendezvous server, from the
//! same UDP port its session endpoint listens on, and registers a short
//! [`HostCode`]. The server sees the host's public ("reflexive") address.
//! A viewer that knows the code asks the server for it; the server tells the
//! viewer where the host is and tells the host where the viewer is, and may
//! offer a relay. Both sides then punch holes towards each other and the
//! viewer opens the normal Renderd session.
//!
//! The rendezvous server is not trusted: it only moves addresses. The
//! session is still authenticated end to end by PIN pairing, which is bound
//! to the session's TLS keys, so a server or relay in the middle cannot
//! read or take over a session.

pub mod client;
pub mod code;
pub mod dial;
pub mod error;
pub mod invite;
pub mod protocol;
pub mod ratelimit;
pub mod server;

pub use client::{
    lan_addrs, HostRegistration, IncomingViewer, PeerInfo, RegistrationEvent, RendezvousTarget,
    ViewerRendezvous,
};
pub use code::{load_or_create_code, load_or_create_code_in, CodeError, HostCode};
pub use dial::{dial_direct, dial_host, direct_candidates, DialOptions, PathKind};
pub use error::RendezvousError;
pub use invite::{Invite, InviteError, InviteKind};
pub use protocol::{
    read_frame, write_frame, ClientMessage, ErrorKind, RelayOffer, ServerMessage, MAX_FRAME_BYTES,
    PROTOCOL_VERSION,
};
pub use server::{RelayAllocator, RendezvousLimits, RendezvousServer};
