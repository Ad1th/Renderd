//! Rendezvous wire protocol.
//!
//! Each message is one frame: a 4-byte big-endian length, then that many
//! bytes of JSON. A frame larger than [`MAX_FRAME_BYTES`] is rejected before
//! any of its body is read.
//!
//! A host opens one bidirectional stream, sends [`ClientMessage::Register`]
//! and keeps the stream open; the server answers with
//! [`ServerMessage::Registered`] and later sends one
//! [`ServerMessage::Incoming`] per viewer. A viewer opens one bidirectional
//! stream, sends [`ClientMessage::Connect`] and reads one
//! [`ServerMessage::Peer`] or [`ServerMessage::Error`].

use std::net::SocketAddr;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::error::RendezvousError;

/// Version of this protocol, sent in every request.
pub const PROTOCOL_VERSION: u16 = 1;

/// Largest frame body, in bytes, either side accepts.
pub const MAX_FRAME_BYTES: usize = 16 * 1024;

/// Most local addresses a request may list; the server drops the rest.
pub const MAX_LOCAL_ADDRS: usize = 8;

/// Bytes a relay bind packet starts with, before the 16-byte token.
pub const RELAY_BIND_MAGIC: &[u8; 8] = b"RNDRELAY";

/// A request from a host or a viewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// A host claims `code` and waits for viewers.
    Register {
        /// Protocol version of the sender, [`PROTOCOL_VERSION`].
        version: u16,
        /// The host code, `XXXX-XXXX`.
        code: String,
        /// The host's addresses on its own network(s), for viewers on the same LAN.
        local_addrs: Vec<SocketAddr>,
    },
    /// A viewer asks where the host with `code` is.
    Connect {
        /// Protocol version of the sender, [`PROTOCOL_VERSION`].
        version: u16,
        /// The host code, `XXXX-XXXX`.
        code: String,
        /// The viewer's addresses on its own network(s).
        local_addrs: Vec<SocketAddr>,
    },
}

/// A reply or event from the rendezvous server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// The host's code is registered.
    Registered {
        /// The host's address as the server sees it.
        reflexive_addr: SocketAddr,
    },
    /// Where the host is, sent to a viewer.
    Peer {
        /// The host's address as the server sees it.
        host_reflexive: SocketAddr,
        /// The host's own local addresses.
        host_local_addrs: Vec<SocketAddr>,
        /// A relay both sides may fall back to.
        relay: Option<RelayOffer>,
    },
    /// A viewer wants to connect, sent to the host.
    Incoming {
        /// The viewer's address as the server sees it.
        viewer_reflexive: SocketAddr,
        /// The viewer's own local addresses.
        viewer_local_addrs: Vec<SocketAddr>,
        /// A relay both sides may fall back to.
        relay: Option<RelayOffer>,
    },
    /// The request was refused.
    Error {
        /// Why it was refused.
        kind: ErrorKind,
        /// Human-readable detail.
        message: String,
    },
}

/// Why the rendezvous server refused a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// No host is registered under that code.
    NotFound,
    /// Too many connections or requests from this address.
    RateLimited,
    /// The request was malformed or of an unsupported version.
    BadRequest,
    /// Another host holds that code.
    CodeTaken,
    /// The server holds as many hosts as it is allowed to.
    ServerFull,
}

/// A relay allocation both sides may bind to when a direct path fails.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayOffer {
    /// UDP address of the relay.
    pub addr: SocketAddr,
    /// The 16-byte allocation token, as 32 lower-case hex digits.
    pub token_hex: String,
}

impl RelayOffer {
    /// Builds an offer from a raw token.
    #[must_use]
    pub fn new(addr: SocketAddr, token: [u8; 16]) -> Self {
        Self {
            addr,
            token_hex: to_hex(&token),
        }
    }

    /// The raw token, or `None` if `token_hex` is not 32 hex digits.
    #[must_use]
    pub fn token(&self) -> Option<[u8; 16]> {
        let mut out = [0_u8; 16];
        from_hex(&self.token_hex, &mut out).then_some(out)
    }

    /// The packet that binds a socket to this allocation:
    /// [`RELAY_BIND_MAGIC`] followed by the token. `None` if the token is malformed.
    #[must_use]
    pub fn bind_packet(&self) -> Option<[u8; 24]> {
        let token = self.token()?;
        let mut packet = [0_u8; 24];
        packet[..8].copy_from_slice(RELAY_BIND_MAGIC);
        packet[8..].copy_from_slice(&token);
        Some(packet)
    }
}

fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 0x0f)]));
    }
    out
}

fn from_hex(text: &str, out: &mut [u8]) -> bool {
    const fn nibble(c: u8) -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    }
    let text = text.as_bytes();
    if text.len() != out.len() * 2 {
        return false;
    }
    for (slot, pair) in out.iter_mut().zip(text.chunks_exact(2)) {
        match (nibble(pair[0]), nibble(pair[1])) {
            (Some(hi), Some(lo)) => *slot = (hi << 4) | lo,
            _ => return false,
        }
    }
    true
}

/// Encodes `message` as one frame: length prefix and JSON body.
///
/// # Errors
/// [`RendezvousError::FrameTooLarge`] if the body is over [`MAX_FRAME_BYTES`].
pub fn encode_frame<T: Serialize>(message: &T) -> Result<Vec<u8>, RendezvousError> {
    let body = serde_json::to_vec(message)?;
    if body.len() > MAX_FRAME_BYTES {
        return Err(RendezvousError::FrameTooLarge(body.len()));
    }
    let len = u32::try_from(body.len()).map_err(|_| RendezvousError::FrameTooLarge(body.len()))?;
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

/// Writes `message` as one frame.
///
/// # Errors
/// [`RendezvousError::FrameTooLarge`] if the message is too large, or the
/// write error.
pub async fn write_frame<W, T>(writer: &mut W, message: &T) -> Result<(), RendezvousError>
where
    W: AsyncWrite + Unpin + Send,
    T: Serialize + Sync,
{
    let frame = encode_frame(message)?;
    writer.write_all(&frame).await?;
    Ok(())
}

/// Reads one frame. Returns `Ok(None)` if the stream ends cleanly before a
/// new frame starts.
///
/// # Errors
/// [`RendezvousError::FrameTooLarge`] for an oversized length prefix (the
/// body is not read), [`RendezvousError::Closed`] if the stream ends inside a
/// frame, [`RendezvousError::Malformed`] for bad JSON, or the read error.
pub async fn read_frame<R, T>(reader: &mut R) -> Result<Option<T>, RendezvousError>
where
    R: AsyncRead + Unpin + Send,
    T: for<'de> Deserialize<'de>,
{
    let mut len = [0_u8; 4];
    let mut filled = 0;
    while filled < len.len() {
        let n = reader.read(&mut len[filled..]).await?;
        if n == 0 {
            return if filled == 0 {
                Ok(None)
            } else {
                Err(RendezvousError::Closed)
            };
        }
        filled += n;
    }
    let len = usize::try_from(u32::from_be_bytes(len)).unwrap_or(usize::MAX);
    if len > MAX_FRAME_BYTES {
        return Err(RendezvousError::FrameTooLarge(len));
    }
    let mut body = vec![0_u8; len];
    reader.read_exact(&mut body).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            RendezvousError::Closed
        } else {
            RendezvousError::Io(e)
        }
    })?;
    Ok(Some(serde_json::from_slice(&body)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[tokio::test]
    async fn test_frames_round_trip() {
        let (mut a, mut b) = tokio::io::duplex(64 * 1024);
        let register = ClientMessage::Register {
            version: PROTOCOL_VERSION,
            code: "ABCD-EFGH".to_string(),
            local_addrs: vec![addr("192.168.1.4:9000"), addr("[fe80::1]:9000")],
        };
        let peer = ServerMessage::Peer {
            host_reflexive: addr("203.0.113.7:41000"),
            host_local_addrs: vec![addr("10.0.0.2:9000")],
            relay: Some(RelayOffer::new(addr("198.51.100.1:3478"), [7; 16])),
        };
        write_frame(&mut a, &register).await.unwrap();
        write_frame(&mut a, &peer).await.unwrap();
        drop(a);

        let got: ClientMessage = read_frame(&mut b).await.unwrap().unwrap();
        assert_eq!(got, register);
        let got: ServerMessage = read_frame(&mut b).await.unwrap().unwrap();
        assert_eq!(got, peer);
        let end: Option<ServerMessage> = read_frame(&mut b).await.unwrap();
        assert!(end.is_none());
    }

    #[tokio::test]
    async fn test_oversized_length_is_rejected_without_reading_the_body() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        let len = u32::try_from(MAX_FRAME_BYTES + 1).unwrap();
        a.write_all(&len.to_be_bytes()).await.unwrap();
        let err = read_frame::<_, ClientMessage>(&mut b).await.unwrap_err();
        assert!(matches!(err, RendezvousError::FrameTooLarge(n) if n == MAX_FRAME_BYTES + 1));
    }

    #[test]
    fn test_oversized_message_is_not_encoded() {
        let message = ServerMessage::Error {
            kind: ErrorKind::BadRequest,
            message: "x".repeat(MAX_FRAME_BYTES),
        };
        assert!(matches!(
            encode_frame(&message),
            Err(RendezvousError::FrameTooLarge(_))
        ));
    }

    #[tokio::test]
    async fn test_truncated_and_malformed_frames_fail() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        a.write_all(&10_u32.to_be_bytes()).await.unwrap();
        a.write_all(b"{\"ty").await.unwrap();
        drop(a);
        assert!(matches!(
            read_frame::<_, ClientMessage>(&mut b).await,
            Err(RendezvousError::Closed)
        ));

        let (mut a, mut b) = tokio::io::duplex(1024);
        a.write_all(&2_u32.to_be_bytes()).await.unwrap();
        a.write_all(b"{}").await.unwrap();
        assert!(matches!(
            read_frame::<_, ClientMessage>(&mut b).await,
            Err(RendezvousError::Malformed(_))
        ));
    }

    #[test]
    fn test_wire_format_is_tagged_snake_case() {
        let message = ServerMessage::Error {
            kind: ErrorKind::CodeTaken,
            message: "taken".to_string(),
        };
        let json = serde_json::to_string(&message).unwrap();
        assert_eq!(
            json,
            r#"{"type":"error","kind":"code_taken","message":"taken"}"#
        );
    }

    #[test]
    fn test_relay_offer_token_and_bind_packet() {
        let token = [0xab; 16];
        let offer = RelayOffer::new(addr("198.51.100.1:3478"), token);
        assert_eq!(offer.token_hex, "ab".repeat(16));
        assert_eq!(offer.token(), Some(token));
        let packet = offer.bind_packet().unwrap();
        assert_eq!(&packet[..8], RELAY_BIND_MAGIC);
        assert_eq!(&packet[8..], &token);

        let bad = RelayOffer {
            addr: offer.addr,
            token_hex: "zz".repeat(16),
        };
        assert!(bad.token().is_none());
        assert!(bad.bind_packet().is_none());
    }
}
