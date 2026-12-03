//! Reconnect after a dropped link or a host IP change (#131).
//!
//! Walks the viewer's reconnect pieces through the issue's scenario: the
//! QUIC connection drops, the overlay says "Reconnecting", the cached
//! address is tried once, then mDNS is searched for the same host UUID only,
//! and the host's new address is taken up. The watchdog's own backoff on the
//! way must leave room inside the 3 s the issue allows; the connect attempt
//! and the mDNS answer come on top and are measured on real hardware.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use renderd_discovery::{DiscoveryEvent, ServiceRecord};
use renderd_viewer::state::ConnectionState;
use renderd_viewer::ui::overlay::StatusOverlay;
use renderd_viewer::{ReconnectWatchdog, WatchdogState};
use uuid::Uuid;

fn found(host_id: Uuid, addr: SocketAddr) -> DiscoveryEvent {
    DiscoveryEvent::Found(ServiceRecord {
        host_id,
        name: "Studio Mac".to_string(),
        addr: addr.ip(),
        port: addr.port(),
        txt: HashMap::new(),
    })
}

#[test]
fn test_host_ip_change_recovers_through_mdns() {
    let host = Uuid::new_v4();
    let old: SocketAddr = "192.168.1.50:4433".parse().unwrap();
    let new: SocketAddr = "192.168.1.77:4433".parse().unwrap();
    let mut watchdog = ReconnectWatchdog::new(host, old);
    let mut overlay = StatusOverlay::default();

    // The stream drops: the overlay goes up over the last frame.
    watchdog.on_disconnect();
    overlay.update_from_state(ConnectionState::Reconnecting);
    assert!(overlay.is_visible());
    assert!(overlay.message().starts_with("Reconnecting"));
    assert_eq!(watchdog.state(), WatchdogState::AttemptingCachedIp);
    assert_eq!(
        watchdog.current_addr(),
        old,
        "cached address is tried first"
    );
    let mut waited = watchdog.current_backoff();

    // The cached address is tried once; mDNS is not trusted before that.
    assert!(!watchdog.process_discovery_event(&found(host, new)));
    watchdog.on_cached_ip_failed();
    assert_eq!(watchdog.state(), WatchdogState::RediscoveringHost);
    waited += watchdog.current_backoff();

    // Another host on the LAN, and a host going away, change nothing.
    assert!(!watchdog.process_discovery_event(&found(Uuid::new_v4(), new)));
    assert!(!watchdog.process_discovery_event(&DiscoveryEvent::Lost(host)));
    assert_eq!(watchdog.state(), WatchdogState::RediscoveringHost);

    // The same host, at its new address.
    assert!(watchdog.process_discovery_event(&found(host, new)));
    assert_eq!(watchdog.state(), WatchdogState::Connected);
    assert_eq!(watchdog.current_addr(), new);
    assert_eq!(watchdog.attempts(), 0);

    overlay.update_from_state(ConnectionState::Connected);
    assert!(
        !overlay.is_visible(),
        "overlay clears once streaming resumes"
    );

    println!("watchdog backoff adds up to {waited:?} before the rediscovered address");
    // Half the budget at most, so the connect attempt and mDNS have the rest.
    assert!(
        waited <= Duration::from_millis(1_500),
        "watchdog backoff alone is {waited:?}, leaving too little of the 3 s budget"
    );
}

#[test]
fn test_the_new_address_is_cached_for_the_next_drop() {
    let host = Uuid::new_v4();
    let first: SocketAddr = "10.0.0.2:4433".parse().unwrap();
    let second: SocketAddr = "10.0.0.9:4433".parse().unwrap();
    let mut watchdog = ReconnectWatchdog::new(host, first);

    watchdog.on_disconnect();
    watchdog.on_cached_ip_failed();
    assert!(watchdog.process_discovery_event(&found(host, second)));

    // A second, brief drop: the address learned last time is tried first.
    watchdog.on_disconnect();
    assert_eq!(watchdog.state(), WatchdogState::AttemptingCachedIp);
    assert_eq!(watchdog.current_addr(), second);
    assert_eq!(watchdog.current_backoff(), Duration::from_millis(500));
}

#[test]
fn test_backoff_is_capped() {
    let host = Uuid::new_v4();
    let mut watchdog = ReconnectWatchdog::new(host, "10.0.0.2:4433".parse().unwrap());
    watchdog.on_disconnect();
    for _ in 0..40 {
        watchdog.on_cached_ip_failed();
        assert!(watchdog.current_backoff() <= Duration::from_secs(30));
    }
    assert_eq!(watchdog.current_backoff(), Duration::from_secs(30));
}
