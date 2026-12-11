//! Connection codes: connect across networks with no server of your own.
//!
//! The host makes a code that lists every address a viewer could reach it
//! at: its LAN addresses, a cable link's addresses, its IPv6 addresses and
//! its public IPv4 address as a free public STUN server saw it. The person
//! sends the code to the other computer in any chat. The viewer dials every
//! address at once and makes a reply code with its own addresses. When both
//! computers are behind NAT, the person sends the reply code back and the
//! host punches towards the viewer, which opens both NATs for the session.
//!
//! A code only carries addresses. Anyone who reads it learns where the
//! computer is, as a phone number would tell, but cannot get in: the session
//! is still authenticated end to end by PIN pairing.
//!
//! The text is `RD` and Crockford base32 of: version, kind, address count,
//! the addresses (family byte, IP, port) and a CRC-16. Case, spaces, dashes
//! and line breaks are ignored when it is read back, so it survives chat
//! apps.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::FromStr;

use thiserror::Error;

/// Crockford base32 alphabet (no I, L, O or U).
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Text every code starts with.
const PREFIX: &str = "RD";

/// Format version in the first byte.
const VERSION: u8 = 1;

/// Most addresses one code carries.
pub const MAX_ADDRS: usize = 8;

/// Who made a code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteKind {
    /// A host's connection code, for the viewer.
    Host,
    /// A viewer's reply code, for the host.
    Viewer,
}

/// A connection code or a reply code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    /// Who made it.
    pub kind: InviteKind,
    /// Where that computer can be reached, best first.
    pub addrs: Vec<SocketAddr>,
}

/// Why text is not a code.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InviteError {
    /// It does not start with `RD`.
    #[error("a connection code starts with RD")]
    Prefix,
    /// A character outside Crockford base32.
    #[error("{0:?} is not allowed in a connection code")]
    Character(char),
    /// Bytes missing or left over, or a wrong check value: the code was cut
    /// short or mistyped.
    #[error("the connection code is incomplete or mistyped")]
    Damaged,
    /// Made by a newer Renderd.
    #[error("the connection code is from a newer Renderd; update this one")]
    Version,
    /// The code has no addresses.
    #[error("the connection code has no addresses")]
    Empty,
}

impl Invite {
    /// A code of `kind` for `addrs`, keeping the first [`MAX_ADDRS`] distinct
    /// ones.
    #[must_use]
    pub fn new(kind: InviteKind, addrs: impl IntoIterator<Item = SocketAddr>) -> Self {
        let mut out: Vec<SocketAddr> = Vec::new();
        for addr in addrs {
            let addr = SocketAddr::new(addr.ip().to_canonical(), addr.port());
            if !out.contains(&addr) && out.len() < MAX_ADDRS {
                out.push(addr);
            }
        }
        Self { kind, addrs: out }
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut out = vec![
            VERSION,
            match self.kind {
                InviteKind::Host => 0,
                InviteKind::Viewer => 1,
            },
        ];
        let count = self.addrs.len().min(MAX_ADDRS);
        // MAX_ADDRS is far below 256.
        #[allow(clippy::cast_possible_truncation)]
        out.push(count as u8);
        for addr in self.addrs.iter().take(MAX_ADDRS) {
            match addr.ip() {
                IpAddr::V4(ip) => {
                    out.push(4);
                    out.extend_from_slice(&ip.octets());
                }
                IpAddr::V6(ip) => {
                    out.push(6);
                    out.extend_from_slice(&ip.octets());
                }
            }
            out.extend_from_slice(&addr.port().to_be_bytes());
        }
        let check = crc16(&out);
        out.extend_from_slice(&check.to_be_bytes());
        out
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, InviteError> {
        if bytes.len() < 2 {
            return Err(InviteError::Damaged);
        }
        let (body, check) = bytes.split_at(bytes.len() - 2);
        if crc16(body).to_be_bytes() != check {
            return Err(InviteError::Damaged);
        }
        let [version, kind, count, rest @ ..] = body else {
            return Err(InviteError::Damaged);
        };
        if *version != VERSION {
            return Err(InviteError::Version);
        }
        let kind = match kind {
            0 => InviteKind::Host,
            1 => InviteKind::Viewer,
            _ => return Err(InviteError::Damaged),
        };
        let mut addrs = Vec::new();
        let mut rest = rest;
        for _ in 0..*count {
            let (ip, tail) = match rest {
                [4, a, b, c, d, tail @ ..] => (IpAddr::V4(Ipv4Addr::new(*a, *b, *c, *d)), tail),
                [6, tail @ ..] if tail.len() >= 16 => {
                    let (octets, tail) = tail.split_at(16);
                    let octets: [u8; 16] = octets.try_into().map_err(|_| InviteError::Damaged)?;
                    (IpAddr::V6(Ipv6Addr::from(octets)), tail)
                }
                _ => return Err(InviteError::Damaged),
            };
            let [p1, p2, tail @ ..] = tail else {
                return Err(InviteError::Damaged);
            };
            addrs.push(SocketAddr::new(ip, u16::from_be_bytes([*p1, *p2])));
            rest = tail;
        }
        if !rest.is_empty() {
            return Err(InviteError::Damaged);
        }
        if addrs.is_empty() {
            return Err(InviteError::Empty);
        }
        Ok(Self { kind, addrs })
    }

    /// Reads a code, ignoring case, spaces, dashes and line breaks.
    ///
    /// # Errors
    /// [`InviteError`] says what is wrong with the text.
    pub fn parse(text: &str) -> Result<Self, InviteError> {
        let cleaned: String = text
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .collect::<String>()
            .to_ascii_uppercase();
        let body = cleaned.strip_prefix(PREFIX).ok_or(InviteError::Prefix)?;
        Self::from_bytes(&decode(body)?)
    }

    /// Whether `text` looks like a code at all, so a field can tell it from
    /// an address.
    #[must_use]
    pub fn looks_like_code(text: &str) -> bool {
        let text = text.trim();
        text.len() > 20
            && text
                .get(..2)
                .is_some_and(|start| start.eq_ignore_ascii_case(PREFIX))
    }
}

impl fmt::Display for Invite {
    /// `RD` and the base32 text in groups of five, joined by dashes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = encode(&self.to_bytes());
        f.write_str(PREFIX)?;
        for chunk in text.as_bytes().chunks(5) {
            f.write_str("-")?;
            // The alphabet is ASCII.
            f.write_str(std::str::from_utf8(chunk).map_err(|_| fmt::Error)?)?;
        }
        Ok(())
    }
}

impl FromStr for Invite {
    type Err = InviteError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Crockford base32 of `bytes`, five bits per character, no padding.
fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 8 / 5 + 1);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(ALPHABET[((buffer >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(ALPHABET[((buffer << (5 - bits)) & 31) as usize]));
    }
    out
}

/// Reverse of [`encode`]. Reads `I` and `L` as `1` and `O` as `0`.
fn decode(text: &str) -> Result<Vec<u8>, InviteError> {
    let mut out = Vec::with_capacity(text.len() * 5 / 8);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for c in text.chars() {
        let c = match c {
            'I' | 'L' => '1',
            'O' => '0',
            other => other,
        };
        let value = ALPHABET
            .iter()
            .position(|&a| char::from(a) == c)
            .ok_or(InviteError::Character(c))?;
        // The position is below 32.
        #[allow(clippy::cast_possible_truncation)]
        let value = value as u32;
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            // Masked to one byte.
            #[allow(clippy::cast_possible_truncation)]
            out.push(((buffer >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

/// CRC-16/CCITT-FALSE, to catch a mistyped or cut code.
fn crc16(bytes: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in bytes {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 == 0 {
                crc << 1
            } else {
                (crc << 1) ^ 0x1021
            };
        }
    }
    crc
}

/// Whether a viewer reaches `addr` without crossing the internet: a private,
/// link-local (cable) or IPv6 unique-local address.
#[must_use]
pub const fn is_nearby(addr: &SocketAddr) -> bool {
    match addr.ip() {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => (ip.segments()[0] & 0xfe00) == 0xfc00,
    }
}

/// This computer's addresses that another computer could dial, with `port`.
///
/// That is every IPv4 address but loopback (private, cable link and public
/// alike) and every IPv6 address but loopback and link-local. Link-local IPv6
/// addresses need the interface's scope id on the dialling side, which a
/// code cannot carry, so a cable link uses its 169.254 address.
#[must_use]
pub fn local_addrs(port: u16) -> Vec<SocketAddr> {
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut v4 = Vec::new();
    let mut v6 = Vec::new();
    for interface in interfaces {
        if interface.is_loopback() {
            continue;
        }
        match interface.ip() {
            IpAddr::V4(ip) if !ip.is_unspecified() => {
                v4.push(SocketAddr::new(IpAddr::V4(ip), port));
            }
            IpAddr::V6(ip)
                if !ip.is_unspecified()
                    && (ip.segments()[0] & 0xffc0) != 0xfe80
                    && ip.to_ipv4_mapped().is_none() =>
            {
                v6.push(SocketAddr::new(IpAddr::V6(ip), port));
            }
            _ => {}
        }
    }
    // Private and cable addresses first: they answer fastest when they work.
    v4.sort_by_key(|addr| !is_nearby(addr));
    v4.into_iter().chain(v6).collect()
}

/// The addresses for a code: this computer's own (see [`local_addrs`]) and
/// the public ones STUN servers saw, nearby addresses first.
#[must_use]
pub fn candidates(port: u16, public: &[SocketAddr]) -> Vec<SocketAddr> {
    let mut all = local_addrs(port);
    for addr in public {
        if !all.contains(addr) {
            all.push(*addr);
        }
    }
    // Keep room for the public addresses: they are the ones that cross NAT.
    let nearby: Vec<SocketAddr> = all.iter().copied().filter(is_nearby).collect();
    let far: Vec<SocketAddr> = all.iter().copied().filter(|a| !is_nearby(a)).collect();
    let keep_nearby = MAX_ADDRS
        .saturating_sub(far.len().min(MAX_ADDRS / 2))
        .min(nearby.len());
    nearby
        .into_iter()
        .take(keep_nearby)
        .chain(far)
        .take(MAX_ADDRS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Invite {
        Invite::new(
            InviteKind::Host,
            [
                "192.168.1.20:4433".parse().unwrap(),
                "169.254.10.2:4433".parse().unwrap(),
                "[2001:db8::20]:4433".parse().unwrap(),
                "203.0.113.7:61001".parse().unwrap(),
            ],
        )
    }

    #[test]
    fn a_code_reads_back_the_same() {
        let invite = sample();
        let text = invite.to_string();
        assert!(text.starts_with("RD-"), "{text}");
        assert_eq!(Invite::parse(&text).unwrap(), invite);
    }

    #[test]
    fn chat_apps_may_change_case_and_spacing() {
        let invite = sample();
        let text = invite.to_string().to_lowercase().replace('-', " ");
        let wrapped = format!("  {}\n{}  ", &text[..20], &text[20..]);
        assert_eq!(Invite::parse(&wrapped).unwrap(), invite);
    }

    #[test]
    fn a_mistyped_code_is_caught() {
        let text = sample().to_string();
        // Change one character to another valid one.
        let mut chars: Vec<char> = text.chars().collect();
        let at = chars.len() - 4;
        chars[at] = if chars[at] == 'A' { 'B' } else { 'A' };
        let typo: String = chars.into_iter().collect();
        assert_eq!(Invite::parse(&typo), Err(InviteError::Damaged));
        // Cut short.
        assert_eq!(
            Invite::parse(&text[..text.len() - 6]),
            Err(InviteError::Damaged)
        );
    }

    #[test]
    fn other_text_is_refused() {
        assert_eq!(Invite::parse("192.168.1.20:4433"), Err(InviteError::Prefix));
        assert_eq!(Invite::parse("RD-UUUU"), Err(InviteError::Character('U')));
        assert!(!Invite::looks_like_code("192.168.1.20"));
        assert!(Invite::looks_like_code(&sample().to_string()));
    }

    #[test]
    fn a_reply_code_says_it_is_from_a_viewer() {
        let reply = Invite::new(InviteKind::Viewer, ["198.51.100.4:50000".parse().unwrap()]);
        assert_eq!(
            Invite::parse(&reply.to_string()).unwrap().kind,
            InviteKind::Viewer
        );
    }

    #[test]
    fn repeats_and_extra_addresses_are_dropped() {
        let addr: SocketAddr = "10.0.0.1:1".parse().unwrap();
        let many = (1..20_u16).map(|port| SocketAddr::new(addr.ip(), port));
        let invite = Invite::new(
            InviteKind::Host,
            std::iter::once(addr).chain([addr]).chain(many),
        );
        assert_eq!(invite.addrs.len(), MAX_ADDRS);
        assert_eq!(invite.addrs[0], addr);
        assert_eq!(invite.addrs[1].port(), 2);
    }

    #[test]
    fn mapped_ipv4_is_written_as_ipv4() {
        let mapped: SocketAddr = "[::ffff:203.0.113.7]:4433".parse().unwrap();
        let invite = Invite::new(InviteKind::Host, [mapped]);
        assert_eq!(invite.addrs[0], "203.0.113.7:4433".parse().unwrap());
    }

    #[test]
    fn nearby_addresses_are_told_apart() {
        assert!(is_nearby(&"192.168.0.2:1".parse().unwrap()));
        assert!(is_nearby(&"169.254.3.4:1".parse().unwrap()));
        assert!(is_nearby(&"[fd00::1]:1".parse().unwrap()));
        assert!(!is_nearby(&"203.0.113.7:1".parse().unwrap()));
        assert!(!is_nearby(&"[2001:db8::1]:1".parse().unwrap()));
    }

    #[test]
    fn public_addresses_always_make_it_into_the_code() {
        let public: SocketAddr = "203.0.113.7:61001".parse().unwrap();
        let list = candidates(4433, &[public]);
        assert!(list.contains(&public));
        assert!(list.len() <= MAX_ADDRS);
    }
}
