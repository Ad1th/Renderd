//! Error type of the `renderd-rendezvous` crate.

use thiserror::Error;

use crate::code::CodeError;
use crate::protocol::ErrorKind;

/// Error from the rendezvous protocol, client or server.
#[derive(Debug, Error)]
pub enum RendezvousError {
    /// QUIC or TLS error from the transport layer.
    #[error(transparent)]
    Net(#[from] renderd_net::NetError),

    /// I/O error on a stream or socket.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// A frame announced more bytes than [`crate::MAX_FRAME_BYTES`].
    #[error("frame of {0} bytes is larger than the limit")]
    FrameTooLarge(usize),

    /// A frame was not valid JSON for the expected message type.
    #[error("malformed frame: {0}")]
    Malformed(#[from] serde_json::Error),

    /// The peer closed the stream before a message arrived.
    #[error("the rendezvous stream closed")]
    Closed,

    /// The peer did not answer in time.
    #[error("the rendezvous server did not answer in time")]
    Timeout,

    /// The peer sent a message that is valid but not expected here.
    #[error("unexpected message: {0}")]
    Unexpected(String),

    /// The rendezvous server refused the request.
    #[error("rendezvous server refused ({kind:?}): {message}")]
    Refused {
        /// Why the server refused.
        kind: ErrorKind,
        /// Human-readable detail from the server.
        message: String,
    },

    /// No path to the host completed a handshake.
    #[error("could not reach the host: {0}")]
    Unreachable(String),

    /// A host code could not be parsed.
    #[error(transparent)]
    Code(#[from] CodeError),
}
