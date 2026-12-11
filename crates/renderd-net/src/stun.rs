//! Just enough STUN (RFC 8489) to learn this endpoint's public address.
//!
//! Renderd asks a public STUN server "what address do my packets come from?"
//! from the same UDP port its QUIC endpoint uses. The answer is the address a
//! peer on another network must send to, and it goes into a connection code.
//! Public STUN servers are free and keep no state about Renderd, so no server
//! of Renderd's own is needed. Only the Binding request and the
//! XOR-MAPPED-ADDRESS (or old MAPPED-ADDRESS) answer are used.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// The fixed value every STUN message carries in bytes 4..8.
pub const MAGIC_COOKIE: u32 = 0x2112_A442;

/// Size of the STUN header.
pub const HEADER_LEN: usize = 20;

/// Message type of a Binding request.
const BINDING_REQUEST: u16 = 0x0001;

/// Message type of a Binding success response.
const BINDING_SUCCESS: u16 = 0x0101;

/// MAPPED-ADDRESS, the plain form old servers send.
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;

/// XOR-MAPPED-ADDRESS, the form every current server sends.
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;

/// Public STUN servers to ask, as `host:port`. Two operators, so one being
/// down or blocked does not stop the code from having a public address.
pub const PUBLIC_SERVERS: &[&str] = &["stun.l.google.com:19302", "stun.cloudflare.com:3478"];

/// A STUN transaction id: 12 random bytes that tie an answer to its request.
pub type TransactionId = [u8; 12];

/// Builds a Binding request with transaction id `id`.
#[must_use]
pub fn binding_request(id: &TransactionId) -> [u8; HEADER_LEN] {
    let mut packet = [0_u8; HEADER_LEN];
    packet[0..2].copy_from_slice(&BINDING_REQUEST.to_be_bytes());
    // Length 0: no attributes.
    packet[4..8].copy_from_slice(&MAGIC_COOKIE.to_be_bytes());
    packet[8..20].copy_from_slice(id);
    packet
}

/// The transaction id of `packet` if it looks like a STUN Binding success
/// response. This is a cheap check, meant to run on every received datagram.
#[must_use]
pub fn response_id(packet: &[u8]) -> Option<TransactionId> {
    if packet.len() < HEADER_LEN || packet[0] & 0xC0 != 0 {
        return None;
    }
    if u16::from_be_bytes([packet[0], packet[1]]) != BINDING_SUCCESS {
        return None;
    }
    if u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]) != MAGIC_COOKIE {
        return None;
    }
    let mut id = [0_u8; 12];
    id.copy_from_slice(&packet[8..20]);
    Some(id)
}

/// Reads the mapped address out of a Binding success response.
///
/// XOR-MAPPED-ADDRESS wins over MAPPED-ADDRESS when both are present.
/// Returns `None` for anything malformed.
#[must_use]
pub fn mapped_address(packet: &[u8]) -> Option<SocketAddr> {
    let id = response_id(packet)?;
    let length = usize::from(u16::from_be_bytes([packet[2], packet[3]]));
    let body = packet.get(HEADER_LEN..HEADER_LEN + length)?;
    let mut plain = None;
    let mut offset = 0;
    while offset + 4 <= body.len() {
        let kind = u16::from_be_bytes([body[offset], body[offset + 1]]);
        let size = usize::from(u16::from_be_bytes([body[offset + 2], body[offset + 3]]));
        let value = body.get(offset + 4..offset + 4 + size)?;
        match kind {
            ATTR_XOR_MAPPED_ADDRESS => return read_address(value, Some(&id)),
            ATTR_MAPPED_ADDRESS => plain = read_address(value, None),
            _ => {}
        }
        // Attributes are padded to four bytes.
        offset += 4 + size.div_ceil(4) * 4;
    }
    plain
}

/// Decodes an address attribute value; with `xor_id` it is the XOR form.
fn read_address(value: &[u8], xor_id: Option<&TransactionId>) -> Option<SocketAddr> {
    if value.len() < 4 {
        return None;
    }
    let cookie = MAGIC_COOKIE.to_be_bytes();
    let mut port = u16::from_be_bytes([value[2], value[3]]);
    if xor_id.is_some() {
        port ^= u16::from_be_bytes([cookie[0], cookie[1]]);
    }
    let ip = match value[1] {
        0x01 => {
            let raw: [u8; 4] = value.get(4..8)?.try_into().ok()?;
            let mut octets = raw;
            if xor_id.is_some() {
                for (byte, key) in octets.iter_mut().zip(cookie) {
                    *byte ^= key;
                }
            }
            IpAddr::V4(Ipv4Addr::from(octets))
        }
        0x02 => {
            let raw: [u8; 16] = value.get(4..20)?.try_into().ok()?;
            let mut octets = raw;
            if let Some(id) = xor_id {
                let key = cookie.iter().chain(id.iter());
                for (byte, key) in octets.iter_mut().zip(key) {
                    *byte ^= key;
                }
            }
            IpAddr::V6(Ipv6Addr::from(octets))
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 5769 section 2.2: a response with XOR-MAPPED-ADDRESS
    /// 192.0.2.1:32853 (and SOFTWARE, MESSAGE-INTEGRITY and FINGERPRINT,
    /// which are skipped here).
    const RFC5769_IPV4: &str = "0101003c2112a442b7e7a701bc34d686fa87dfae\
        8022000b7465737420766563746f7220\
        002000080001a147e112a643\
        000800142b91f599fd9e90c38c7489f92af9ba53f06be7d7\
        80280004c07d4c96";

    /// RFC 5769 section 2.3: the same for 2001:db8:1234:5678:11:2233:4455:6677
    /// port 32853.
    const RFC5769_IPV6: &str = "010100482112a442b7e7a701bc34d686fa87dfae\
        8022000b7465737420766563746f7220\
        002000140002a1470113a9faa5d3f179bc25f4b5bed2b9d9\
        00080014a382954e4be67bf11784c97c8292c275bfe3ed41\
        80280004c8fb0b4c";

    fn bytes(hex: &str) -> Vec<u8> {
        let hex: String = hex.split_whitespace().collect();
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn reads_the_rfc_5769_ipv4_answer() {
        let packet = bytes(RFC5769_IPV4);
        assert_eq!(
            mapped_address(&packet),
            Some("192.0.2.1:32853".parse().unwrap())
        );
    }

    #[test]
    fn reads_the_rfc_5769_ipv6_answer() {
        let packet = bytes(RFC5769_IPV6);
        assert_eq!(
            mapped_address(&packet),
            Some(
                "[2001:db8:1234:5678:11:2233:4455:6677]:32853"
                    .parse()
                    .unwrap()
            )
        );
    }

    #[test]
    fn a_request_has_the_cookie_and_the_id() {
        let id = [7_u8; 12];
        let request = binding_request(&id);
        assert_eq!(&request[0..4], &[0, 1, 0, 0]);
        assert_eq!(&request[4..8], &MAGIC_COOKIE.to_be_bytes());
        assert_eq!(&request[8..], &id);
        // A request is not mistaken for an answer.
        assert_eq!(response_id(&request), None);
    }

    #[test]
    fn quic_and_short_packets_are_not_stun() {
        assert_eq!(response_id(&[0xC0; 40]), None);
        assert_eq!(response_id(&[0x01, 0x01, 0, 0]), None);
        assert_eq!(mapped_address(&[0x41; 64]), None);
    }

    #[test]
    fn a_truncated_answer_is_refused() {
        let packet = bytes(RFC5769_IPV4);
        assert_eq!(mapped_address(&packet[..30]), None);
    }
}
