//! Network transport, TLS configuration, and control stream framing for Renderd.

pub mod auth;
pub mod burst;
pub mod client;
pub mod connection;
pub mod error;
pub mod file_names;
pub mod file_session;
pub mod file_stream;
pub mod file_transfer;
pub mod framing;
pub mod mock;
pub mod raw;
pub mod server;
pub mod stun;
pub mod tap;
pub mod tls;
pub mod transport;

pub use burst::FragmentBurst;
pub use client::QuicClient;
pub use connection::{closed_or_silent, QuicConnectionExt};
pub use error::NetError;
pub use file_names::sanitize_file_name;
pub use file_stream::{read_file_header, write_file_header, MAX_FILE_HEADER_SIZE};
pub use framing::{recv_control, run_control_writer, send_control};
pub use mock::MockConnection;
pub use raw::RawSender;
pub use server::QuicServer;
pub use tap::{public_servers, StunWatch};
pub use tls::{cert_sha256_hex, ClientTlsConfig, ServerTlsConfig, RENDEZVOUS_ALPN, SESSION_ALPN};
