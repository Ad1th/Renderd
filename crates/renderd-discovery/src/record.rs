//! Discovery service records and event notifications.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
use uuid::Uuid;

/// Service discovery record describing an advertised or discovered Renderd host daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceRecord {
    /// Host UUID identifier.
    pub host_id: Uuid,

    /// Human-readable host display name.
    pub name: String,

    /// IP address of host.
    pub addr: IpAddr,

    /// UDP port number host is listening on.
    pub port: u16,

    /// Key-value pairs embedded in mDNS TXT record.
    pub txt: HashMap<String, String>,
}

/// Event emitted by a [`Browser`] when host services appear or disappear on the local network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryEvent {
    /// A new or updated host service was found.
    Found(ServiceRecord),

    /// A previously discovered host service went offline.
    Lost(Uuid),
}

/// Returns true if the given IPv6 address is in the link-local scope (`fe80::/10`).
#[must_use]
pub const fn is_link_local_v6(v6: &std::net::Ipv6Addr) -> bool {
    (v6.segments()[0] & 0xffc0) == 0xfe80
}

/// Calculates a preference score for an IP address. Higher score means higher priority.
///
/// Preference ranking:
/// - 4: Usable IPv4 (non-loopback, non-unspecified)
/// - 3: IPv4 loopback (127.0.0.1)
/// - 3: Global / Routable IPv6 (non-link-local, non-loopback, non-unspecified)
/// - 2: IPv6 loopback (`::1`)
/// - 1: Unscoped IPv6 link-local (`fe80::/10`)
/// - 0: Unspecified (0.0.0.0 or ::)
#[must_use]
pub const fn address_score(addr: &IpAddr) -> u8 {
    match addr {
        IpAddr::V4(v4) => {
            if v4.is_unspecified() {
                0
            } else if v4.is_loopback() {
                3
            } else {
                4
            }
        }
        IpAddr::V6(v6) => {
            if v6.is_unspecified() {
                0
            } else if is_link_local_v6(v6) {
                1
            } else if v6.is_loopback() {
                2
            } else {
                3
            }
        }
    }
}

/// Selects the address this computer most likely reaches the other one at.
///
/// The kind of address decides first ([`address_score`]). Among equals, one on a network this
/// computer is on too wins: a computer with WSL, a virtual machine or a VPN also announces
/// addresses that nobody else can reach. The last one wins a tie.
#[must_use]
pub fn select_best_address(addrs: &[IpAddr]) -> Option<IpAddr> {
    best_address(addrs, source_address)
}

/// [`select_best_address`] with `source_of` telling which address of this computer packets to
/// an address leave from.
fn best_address(addrs: &[IpAddr], source_of: impl Fn(IpAddr) -> Option<IpAddr>) -> Option<IpAddr> {
    addrs.iter().copied().max_by_key(|&addr| {
        let shared = source_of(addr)
            // This computer has that address itself, so it says nothing about the other one.
            .filter(|&source| source != addr)
            .map_or(0, |source| shared_prefix(source, addr));
        (address_score(&addr), shared)
    })
}

/// How many leading bits two addresses share, counted up to the size of a usual home network.
fn shared_prefix(a: IpAddr, b: IpAddr) -> u32 {
    match (a, b) {
        (IpAddr::V4(a), IpAddr::V4(b)) => (u32::from(a) ^ u32::from(b)).leading_zeros().min(24),
        (IpAddr::V6(a), IpAddr::V6(b)) => (u128::from(a) ^ u128::from(b)).leading_zeros().min(64),
        _ => 0,
    }
}

/// The address of this computer that packets to `addr` leave from. Sends nothing: connecting
/// a UDP socket only looks up the route.
fn source_address(addr: IpAddr) -> Option<IpAddr> {
    let any = match addr {
        IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    };
    let socket = UdpSocket::bind((any, 0)).ok()?;
    socket.connect((addr, 9)).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_address_score_ipv4_preferred_over_ipv6_link_local() {
        let v4: IpAddr = "10.243.73.235".parse().unwrap();
        let v6_link_local: IpAddr = "fe80::1cdb:c5ef:65b1:8ba1".parse().unwrap();

        assert!(address_score(&v4) > address_score(&v6_link_local));
    }

    #[test]
    fn test_select_best_address_prefer_ipv4() {
        let v4: IpAddr = "10.243.73.235".parse().unwrap();
        let v6_link_local: IpAddr = "fe80::1cdb:c5ef:65b1:8ba1".parse().unwrap();

        let addrs = vec![v6_link_local, v4];
        assert_eq!(select_best_address(&addrs), Some(v4));

        let addrs_rev = vec![v4, v6_link_local];
        assert_eq!(select_best_address(&addrs_rev), Some(v4));
    }

    #[test]
    fn test_select_best_address_global_v6_over_link_local() {
        let v6_global: IpAddr = "2001:db8::1".parse().unwrap();
        let v6_link_local: IpAddr = "fe80::1cdb:c5ef:65b1:8ba1".parse().unwrap();

        let addrs = vec![v6_link_local, v6_global];
        assert_eq!(select_best_address(&addrs), Some(v6_global));
    }

    /// Where packets leave from on a computer at 192.168.1.30 that also runs `VirtualBox`.
    fn source_at_home(addr: IpAddr) -> Option<IpAddr> {
        let source = if addr.to_string().starts_with("192.168.56.") {
            "192.168.56.1"
        } else {
            "192.168.1.30"
        };
        source.parse().ok()
    }

    #[test]
    fn test_best_address_is_on_a_network_both_computers_are_on() {
        let lan: IpAddr = "192.168.1.20".parse().unwrap();
        let wsl: IpAddr = "172.29.64.1".parse().unwrap();
        // The other computer's VirtualBox adapter has the same address as the one here.
        let virtualbox: IpAddr = "192.168.56.1".parse().unwrap();
        for addrs in [
            [lan, wsl, virtualbox],
            [wsl, virtualbox, lan],
            [virtualbox, lan, wsl],
        ] {
            assert_eq!(best_address(&addrs, source_at_home), Some(lan));
        }
        // With nothing else to go by, any of them is better than none.
        assert_eq!(best_address(&[wsl], source_at_home), Some(wsl));
        assert_eq!(best_address(&[wsl, virtualbox], |_| None), Some(virtualbox));
    }

    /// A computer that got a new address is not held to the old one.
    #[test]
    fn test_the_latest_of_two_addresses_on_one_network_wins() {
        let old: IpAddr = "192.168.1.29".parse().unwrap();
        let new: IpAddr = "192.168.1.200".parse().unwrap();
        assert_eq!(best_address(&[old, new], source_at_home), Some(new));
    }

    #[test]
    fn test_select_best_address_empty() {
        assert_eq!(select_best_address(&[]), None);
    }

    #[test]
    fn test_is_link_local_v6() {
        let ll: Ipv6Addr = "fe80::1".parse().unwrap();
        let global: Ipv6Addr = "2001:db8::1".parse().unwrap();
        let loopback: Ipv6Addr = "::1".parse().unwrap();

        assert!(is_link_local_v6(&ll));
        assert!(!is_link_local_v6(&global));
        assert!(!is_link_local_v6(&loopback));
    }
}
