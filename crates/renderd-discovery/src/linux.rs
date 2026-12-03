//! Linux mDNS advertisement and discovery backend built on the pure Rust `mdns-sd` crate.
//!
//! `mdns-sd` speaks multicast DNS itself, so it needs no Avahi development files and can run
//! next to a system Avahi daemon (both join the mDNS group with `SO_REUSEADDR`). The wire
//! format is kept identical to the macOS Bonjour backend so a Linux viewer finds a macOS or
//! Windows host and the other way round: service type `_renderd._udp`, TXT keys `version`,
//! `id` and `name` followed by the caller's own TXT pairs, and the instance name is the
//! record's display name.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Duration;

use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
use tokio::sync::mpsc::{channel, Receiver, Sender};
use uuid::Uuid;

use crate::error::DiscoveryError;
use crate::record::{is_link_local_v6, select_best_address, DiscoveryEvent, ServiceRecord};
use crate::traits::{Advertiser, Browser};

/// Service type and domain, with the trailing dot `mdns-sd` expects.
const SERVICE_TYPE: &str = "_renderd._udp.local.";

/// TXT `version` value, the same constant the macOS backend writes.
const TXT_VERSION: &str = "1";

/// Largest `key=value` TXT string; the length prefix on the wire is a single byte.
const TXT_ITEM_MAX: usize = 255;

/// Port assumed when a resolved service carries none, as the Windows backend does.
const FALLBACK_PORT: u16 = 4433;

/// How long to wait for the goodbye packet to be queued before shutting the daemon down.
const UNREGISTER_WAIT: Duration = Duration::from_millis(500);

/// TXT keys that always come from the [`ServiceRecord`] fields, never from `record.txt`.
const RESERVED_TXT_KEYS: [&str; 3] = ["version", "id", "name"];

/// Builds the TXT pairs advertised for `record`.
///
/// Order and content match the macOS backend: `version`, `id`, `name`, then the record's own
/// pairs. Unlike macOS, a key in `record.txt` that repeats one of those three is dropped
/// rather than written twice, because a duplicate key is ambiguous to readers (the host
/// passes its own `id` in `txt`). Pairs that would not fit in one TXT string are skipped, as
/// macOS does, instead of failing the whole registration. Own pairs are sorted so the record
/// is stable across restarts.
#[must_use]
pub fn encode_txt(record: &ServiceRecord) -> Vec<(String, String)> {
    let mut pairs = vec![
        ("version".to_string(), TXT_VERSION.to_string()),
        ("id".to_string(), record.host_id.to_string()),
        ("name".to_string(), record.name.clone()),
    ];

    let mut extra: Vec<(&String, &String)> = record
        .txt
        .iter()
        .filter(|(k, _)| !RESERVED_TXT_KEYS.contains(&k.as_str()))
        .collect();
    extra.sort();
    pairs.extend(extra.into_iter().map(|(k, v)| (k.clone(), v.clone())));

    pairs.retain(|(k, v)| is_valid_txt_key(k) && k.len() + 1 + v.len() <= TXT_ITEM_MAX);
    pairs
}

/// Whether `key` may appear in a TXT record (RFC 6763 section 6.4: printable ASCII, no `=`).
fn is_valid_txt_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| (0x20..=0x7e).contains(&b) && b != b'=')
}

/// Decodes TXT properties into a string map.
///
/// A key without a value (a boolean attribute) maps to an empty string. Values that are not
/// valid UTF-8 are converted lossily. If a key repeats, the first occurrence wins, which is
/// what RFC 6763 section 6.4 prescribes.
#[must_use]
pub fn decode_txt<'a, I>(props: I) -> HashMap<String, String>
where
    I: IntoIterator<Item = (&'a str, Option<&'a [u8]>)>,
{
    let mut out = HashMap::new();
    for (key, val) in props {
        out.entry(key.to_string()).or_insert_with(|| {
            val.map_or_else(String::new, |v| String::from_utf8_lossy(v).into_owned())
        });
    }
    out
}

/// Derives the host id of a discovered service.
///
/// The TXT `id` is used when it parses as a UUID. Otherwise the id is a v5 UUID of the
/// instance name, which is exactly what the macOS and Windows browsers use, so peers that
/// do not publish an `id` still map to a stable value.
#[must_use]
#[allow(clippy::implicit_hasher)]
pub fn host_id_for(txt: &HashMap<String, String>, instance_name: &str) -> Uuid {
    txt.get("id")
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
        .unwrap_or_else(|| Uuid::new_v5(&Uuid::NAMESPACE_DNS, instance_name.as_bytes()))
}

/// Filters `addrs` down to ones a viewer can actually dial.
///
/// Unspecified addresses are useless, and IPv6 link-local addresses cannot be used because a
/// [`ServiceRecord`] has no room for the interface scope id they need.
#[must_use]
pub fn usable_addresses(addrs: &[IpAddr]) -> Vec<IpAddr> {
    addrs
        .iter()
        .copied()
        .filter(|a| match a {
            IpAddr::V4(v4) => !v4.is_unspecified(),
            IpAddr::V6(v6) => !v6.is_unspecified() && !is_link_local_v6(v6),
        })
        .collect()
}

/// Converts a resolved mDNS service into a [`ServiceRecord`].
///
/// Returns `None` when no usable address is known yet, so the viewer never gets a host it
/// cannot reach (the Windows backend behaves the same way). The display name is the TXT
/// `name`, falling back to the instance name. The address is chosen with
/// [`select_best_address`].
#[must_use]
#[allow(clippy::implicit_hasher)]
pub fn record_from_resolved(
    instance_name: &str,
    port: u16,
    addrs: &[IpAddr],
    txt: HashMap<String, String>,
) -> Option<ServiceRecord> {
    let addr = select_best_address(&usable_addresses(addrs))?;
    let name = txt
        .get("name")
        .filter(|n| !n.is_empty())
        .cloned()
        .unwrap_or_else(|| instance_name.to_string());
    let port = if port == 0 { FALLBACK_PORT } else { port };

    Some(ServiceRecord {
        host_id: host_id_for(&txt, instance_name),
        name,
        addr,
        port,
        txt,
    })
}

/// Builds a valid DNS label for the SRV target host from a display name.
///
/// The target is deliberately not the machine's own hostname: a system Avahi daemon owns
/// `<hostname>.local.` and a second responder claiming it would cause conflict renames.
fn host_label(name: &str, host_id: &Uuid) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() || trimmed.len() > 63 {
        format!("renderd-{}", &host_id.simple().to_string()[..8])
    } else {
        trimmed.to_string()
    }
}

/// Removes the service type suffix from a fullname and unescapes the instance name.
fn instance_name_of(fullname: &str) -> String {
    mdns_sd::instance_name_unescaped(fullname)
}

/// Applies the loopback choice to a daemon. Loopback is on by default in `mdns-sd`, which
/// would publish `127.0.0.1` to the whole network, so it is switched off unless asked for.
fn configure_loopback(daemon: &ServiceDaemon, loopback: bool) {
    if loopback {
        return;
    }
    for kind in [IfKind::LoopbackV4, IfKind::LoopbackV6] {
        if let Err(e) = daemon.disable_interface(kind) {
            tracing::debug!(error = %e, "mdns: could not disable loopback interface");
        }
    }
}

/// mDNS advertiser for Linux using `mdns-sd`.
pub struct MdnsAdvertiser {
    daemon: Option<ServiceDaemon>,
    fullname: Option<String>,
    loopback: bool,
}

impl std::fmt::Debug for MdnsAdvertiser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `ServiceDaemon` has no Debug impl, so report only whether it is running.
        f.debug_struct("MdnsAdvertiser")
            .field("running", &self.daemon.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for MdnsAdvertiser {
    fn default() -> Self {
        Self::new()
    }
}

impl MdnsAdvertiser {
    /// Creates a new [`MdnsAdvertiser`] that is not yet advertising.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            daemon: None,
            fullname: None,
            loopback: false,
        }
    }

    /// Also announces on loopback interfaces. Off by default because a loopback address is
    /// no use to other machines; it exists so a same-machine test can see the service.
    #[must_use]
    pub const fn with_loopback(mut self, loopback: bool) -> Self {
        self.loopback = loopback;
        self
    }

    fn build_info(record: &ServiceRecord) -> Result<ServiceInfo, DiscoveryError> {
        let hostname = format!("{}.local.", host_label(&record.name, &record.host_id));
        let txt: HashMap<String, String> = encode_txt(record).into_iter().collect();

        let info = if record.addr.is_unspecified() {
            // The host passes 0.0.0.0 to mean "wherever I am reachable". Leave the address
            // list empty and let the daemon publish (and keep updating) the real interface
            // addresses.
            ServiceInfo::new(SERVICE_TYPE, &record.name, &hostname, (), record.port, txt)
                .map(ServiceInfo::enable_addr_auto)
        } else {
            ServiceInfo::new(
                SERVICE_TYPE,
                &record.name,
                &hostname,
                record.addr,
                record.port,
                txt,
            )
        };
        info.map_err(|e| DiscoveryError::ServiceRegistrationFailed(e.to_string()))
    }
}

impl Advertiser for MdnsAdvertiser {
    fn register(&mut self, record: &ServiceRecord) -> Result<(), DiscoveryError> {
        self.unregister()?;

        let info = Self::build_info(record)?;
        let fullname = info.get_fullname().to_string();

        let daemon = ServiceDaemon::new()
            .map_err(|e| DiscoveryError::ServiceRegistrationFailed(e.to_string()))?;
        configure_loopback(&daemon, self.loopback);
        if let Err(e) = daemon.register(info) {
            let _ = daemon.shutdown();
            return Err(DiscoveryError::ServiceRegistrationFailed(e.to_string()));
        }

        self.daemon = Some(daemon);
        self.fullname = Some(fullname);
        Ok(())
    }

    fn unregister(&mut self) -> Result<(), DiscoveryError> {
        if let Some(daemon) = self.daemon.take() {
            if let Some(fullname) = self.fullname.take() {
                // Wait briefly so the goodbye (TTL 0) packet is sent before the daemon dies,
                // otherwise browsers keep showing the host until the record expires.
                if let Ok(status) = daemon.unregister(&fullname) {
                    let _ = status.recv_timeout(UNREGISTER_WAIT);
                }
            }
            let _ = daemon.shutdown();
        }
        Ok(())
    }
}

impl Drop for MdnsAdvertiser {
    fn drop(&mut self) {
        let _ = self.unregister();
    }
}

/// mDNS browser for Linux using `mdns-sd`.
pub struct MdnsBrowser {
    daemon: Option<ServiceDaemon>,
    loopback: bool,
}

impl std::fmt::Debug for MdnsBrowser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `ServiceDaemon` has no Debug impl, so report only whether it is running.
        f.debug_struct("MdnsBrowser")
            .field("running", &self.daemon.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for MdnsBrowser {
    fn default() -> Self {
        Self::new()
    }
}

impl MdnsBrowser {
    /// Creates a new [`MdnsBrowser`] that is not yet browsing.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            daemon: None,
            loopback: false,
        }
    }

    /// Also listens on loopback interfaces. Off by default; used by same-machine tests.
    #[must_use]
    pub const fn with_loopback(mut self, loopback: bool) -> Self {
        self.loopback = loopback;
        self
    }
}

/// Turns one `mdns-sd` event into zero or one [`DiscoveryEvent`].
///
/// `known` maps a service fullname to the host id it resolved to, so a later removal (which
/// only carries the fullname) reports the same id even when that id came from the TXT record.
fn translate_event(
    event: ServiceEvent,
    known: &mut HashMap<String, Uuid>,
) -> Option<DiscoveryEvent> {
    match event {
        ServiceEvent::ServiceResolved(service) => {
            let instance = instance_name_of(&service.fullname);
            let addrs: Vec<IpAddr> = service
                .addresses
                .iter()
                .map(mdns_sd::ScopedIp::to_ip_addr)
                .collect();
            let txt = decode_txt(service.txt_properties.iter().map(|p| (p.key(), p.val())));
            let record = record_from_resolved(&instance, service.port, &addrs, txt)?;
            known.insert(service.fullname.clone(), record.host_id);
            Some(DiscoveryEvent::Found(record))
        }
        ServiceEvent::ServiceRemoved(_, fullname) => {
            let id = known.remove(&fullname).unwrap_or_else(|| {
                Uuid::new_v5(&Uuid::NAMESPACE_DNS, instance_name_of(&fullname).as_bytes())
            });
            Some(DiscoveryEvent::Lost(id))
        }
        _ => None,
    }
}

/// Pumps `mdns-sd` events into the tokio channel until either side goes away.
///
/// Runs on its own thread so browsing works whether or not a tokio runtime is current.
fn forward_events(events: &mdns_sd::Receiver<ServiceEvent>, tx: &Sender<DiscoveryEvent>) {
    let mut known = HashMap::new();
    while let Ok(event) = events.recv() {
        if let Some(out) = translate_event(event, &mut known) {
            // Blocking send keeps a Lost event from being dropped when the consumer is busy.
            if tx.blocking_send(out).is_err() {
                break;
            }
        }
    }
}

impl Browser for MdnsBrowser {
    fn start_browse(&mut self) -> Result<Receiver<DiscoveryEvent>, DiscoveryError> {
        self.stop_browse()?;

        let daemon = ServiceDaemon::new().map_err(|e| DiscoveryError::BindFailed(e.to_string()))?;
        configure_loopback(&daemon, self.loopback);
        let events = daemon
            .browse(SERVICE_TYPE)
            .map_err(|e| DiscoveryError::BrowseFailed(e.to_string()))?;

        let (tx, rx) = channel(32);
        std::thread::Builder::new()
            .name("renderd-mdns-browse".to_string())
            .spawn(move || forward_events(&events, &tx))
            .map_err(|e| DiscoveryError::BrowseFailed(e.to_string()))?;

        self.daemon = Some(daemon);
        Ok(rx)
    }

    fn stop_browse(&mut self) -> Result<(), DiscoveryError> {
        if let Some(daemon) = self.daemon.take() {
            let _ = daemon.stop_browse(SERVICE_TYPE);
            // Shutting the daemon down drops its event sender, which ends the forwarding
            // thread and closes the receiver the caller holds.
            let _ = daemon.shutdown();
        }
        Ok(())
    }
}

impl Drop for MdnsBrowser {
    fn drop(&mut self) {
        let _ = self.stop_browse();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn sample_record() -> ServiceRecord {
        let mut txt = HashMap::new();
        txt.insert("width".to_string(), "1920".to_string());
        txt.insert("height".to_string(), "1080".to_string());
        txt.insert("fps".to_string(), "60".to_string());
        ServiceRecord {
            host_id: Uuid::parse_str("11111111-2222-3333-4444-555555555555").unwrap(),
            name: "renderd-11111111".to_string(),
            addr: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: 4433,
            txt,
        }
    }

    #[test]
    fn test_encode_txt_core_keys_first() {
        let pairs = encode_txt(&sample_record());
        assert_eq!(pairs[0], ("version".to_string(), "1".to_string()));
        assert_eq!(
            pairs[1],
            (
                "id".to_string(),
                "11111111-2222-3333-4444-555555555555".to_string()
            )
        );
        assert_eq!(
            pairs[2],
            ("name".to_string(), "renderd-11111111".to_string())
        );
        let keys: Vec<&str> = pairs[3..].iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["fps", "height", "width"]);
    }

    #[test]
    fn test_encode_txt_does_not_duplicate_reserved_keys() {
        let mut rec = sample_record();
        rec.txt
            .insert("id".to_string(), "not-the-real-id".to_string());
        rec.txt.insert("version".to_string(), "9".to_string());
        let pairs = encode_txt(&rec);
        assert_eq!(pairs.iter().filter(|(k, _)| k == "id").count(), 1);
        assert_eq!(pairs.iter().filter(|(k, _)| k == "version").count(), 1);
        assert_eq!(pairs[0].1, "1");
        assert_eq!(pairs[1].1, rec.host_id.to_string());
    }

    #[test]
    fn test_encode_txt_skips_oversized_and_invalid_pairs() {
        let mut rec = sample_record();
        rec.txt.insert("big".to_string(), "x".repeat(300));
        rec.txt.insert("bad=key".to_string(), "v".to_string());
        rec.txt.insert(String::new(), "v".to_string());
        let pairs = encode_txt(&rec);
        assert!(pairs.iter().all(|(k, _)| k != "big" && k != "bad=key"));
        assert!(pairs.iter().all(|(k, _)| !k.is_empty()));
        assert!(pairs.iter().all(|(k, v)| k.len() + 1 + v.len() <= 255));
    }

    #[test]
    fn test_decode_txt_values_and_flags() {
        let raw: Vec<(&str, Option<&[u8]>)> = vec![
            ("version", Some(b"1".as_slice())),
            ("flag", None),
            ("bin", Some(&[0x66, 0xff, 0x6f])),
        ];
        let txt = decode_txt(raw);
        assert_eq!(txt["version"], "1");
        assert_eq!(txt["flag"], "");
        assert_eq!(txt["bin"], "f\u{fffd}o");
    }

    #[test]
    fn test_decode_txt_first_duplicate_wins() {
        let raw: Vec<(&str, Option<&[u8]>)> = vec![
            ("id", Some(b"first".as_slice())),
            ("id", Some(b"second".as_slice())),
        ];
        assert_eq!(decode_txt(raw)["id"], "first");
    }

    #[test]
    fn test_encode_decode_round_trip() {
        let rec = sample_record();
        let pairs = encode_txt(&rec);
        let txt = decode_txt(pairs.iter().map(|(k, v)| (k.as_str(), Some(v.as_bytes()))));
        assert_eq!(txt["id"], rec.host_id.to_string());
        assert_eq!(txt["name"], rec.name);
        assert_eq!(txt["fps"], "60");
    }

    #[test]
    fn test_host_id_prefers_txt_id() {
        let id = Uuid::new_v4();
        let mut txt = HashMap::new();
        txt.insert("id".to_string(), id.to_string());
        assert_eq!(host_id_for(&txt, "whatever"), id);
    }

    #[test]
    fn test_host_id_falls_back_to_name_hash() {
        let expected = Uuid::new_v5(&Uuid::NAMESPACE_DNS, b"my-host");
        assert_eq!(host_id_for(&HashMap::new(), "my-host"), expected);

        let mut txt = HashMap::new();
        txt.insert("id".to_string(), "garbage".to_string());
        assert_eq!(host_id_for(&txt, "my-host"), expected);
    }

    #[test]
    fn test_usable_addresses_drops_unspecified_and_link_local() {
        let v4: IpAddr = "10.0.0.5".parse().unwrap();
        let addrs = [
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V6(Ipv6Addr::UNSPECIFIED),
            "fe80::1".parse().unwrap(),
            "2001:db8::1".parse().unwrap(),
            v4,
        ];
        let usable = usable_addresses(&addrs);
        assert_eq!(usable.len(), 2);
        assert!(usable.contains(&v4));
        assert!(usable.contains(&"2001:db8::1".parse().unwrap()));
    }

    #[test]
    fn test_record_from_resolved_prefers_ipv4_and_txt_name() {
        let id = Uuid::new_v4();
        let mut txt = HashMap::new();
        txt.insert("id".to_string(), id.to_string());
        txt.insert("name".to_string(), "Living Room Mac".to_string());
        let addrs: Vec<IpAddr> = vec![
            "2001:db8::9".parse().unwrap(),
            "192.168.1.20".parse().unwrap(),
        ];

        let rec = record_from_resolved("renderd-abcd1234", 4433, &addrs, txt).unwrap();
        assert_eq!(rec.host_id, id);
        assert_eq!(rec.name, "Living Room Mac");
        assert_eq!(rec.addr, "192.168.1.20".parse::<IpAddr>().unwrap());
        assert_eq!(rec.port, 4433);
        assert_eq!(rec.txt["id"], id.to_string());
    }

    #[test]
    fn test_record_from_resolved_without_txt_matches_other_platforms() {
        let addrs: Vec<IpAddr> = vec!["10.1.1.1".parse().unwrap()];
        let rec = record_from_resolved("winhost", 0, &addrs, HashMap::new()).unwrap();
        assert_eq!(rec.name, "winhost");
        assert_eq!(rec.host_id, Uuid::new_v5(&Uuid::NAMESPACE_DNS, b"winhost"));
        assert_eq!(rec.port, 4433);
    }

    #[test]
    fn test_record_from_resolved_needs_usable_address() {
        let only_ll: Vec<IpAddr> = vec!["fe80::1".parse().unwrap()];
        assert!(record_from_resolved("h", 4433, &only_ll, HashMap::new()).is_none());
        assert!(record_from_resolved("h", 4433, &[], HashMap::new()).is_none());
    }

    #[test]
    fn test_host_label_sanitises_names() {
        let id = Uuid::parse_str("abcdef01-0000-0000-0000-000000000000").unwrap();
        assert_eq!(host_label("My Mac (2)", &id), "My-Mac--2");
        assert_eq!(host_label("!!!", &id), "renderd-abcdef01");
        assert_eq!(host_label(&"a".repeat(64), &id), "renderd-abcdef01");
    }

    #[test]
    fn test_removed_event_reuses_id_from_resolution() {
        let id = Uuid::new_v4();
        let mut known = HashMap::new();
        known.insert("host._renderd._udp.local.".to_string(), id);
        let ev = ServiceEvent::ServiceRemoved(
            SERVICE_TYPE.to_string(),
            "host._renderd._udp.local.".to_string(),
        );
        assert_eq!(
            translate_event(ev, &mut known),
            Some(DiscoveryEvent::Lost(id))
        );
        assert!(known.is_empty());
    }

    #[test]
    fn test_removed_event_unknown_falls_back_to_name_hash() {
        let ev = ServiceEvent::ServiceRemoved(
            SERVICE_TYPE.to_string(),
            "winhost._renderd._udp.local.".to_string(),
        );
        let expected = Uuid::new_v5(&Uuid::NAMESPACE_DNS, b"winhost");
        assert_eq!(
            translate_event(ev, &mut HashMap::new()),
            Some(DiscoveryEvent::Lost(expected))
        );
    }

    #[test]
    fn test_other_events_are_ignored() {
        let ev = ServiceEvent::SearchStarted(SERVICE_TYPE.to_string());
        assert_eq!(translate_event(ev, &mut HashMap::new()), None);
    }

    #[test]
    fn test_build_info_uses_auto_addresses_for_unspecified() {
        let info = MdnsAdvertiser::build_info(&sample_record()).unwrap();
        assert!(info.is_addr_auto());
        assert_eq!(info.get_fullname(), "renderd-11111111._renderd._udp.local.");
        assert_eq!(info.get_hostname(), "renderd-11111111.local.");
        assert_eq!(info.get_property_val_str("version"), Some("1"));
        assert_eq!(info.get_property_val_str("width"), Some("1920"));
    }

    #[test]
    fn test_build_info_keeps_explicit_address() {
        let mut rec = sample_record();
        rec.addr = "192.168.7.7".parse().unwrap();
        let info = MdnsAdvertiser::build_info(&rec).unwrap();
        assert!(!info.is_addr_auto());
        assert!(info
            .get_addresses_v4()
            .contains(&"192.168.7.7".parse::<Ipv4Addr>().unwrap()));
    }

    #[test]
    fn test_constructors_start_idle() {
        assert!(MdnsAdvertiser::new().daemon.is_none());
        assert!(MdnsBrowser::new().daemon.is_none());
    }

    /// Advertises `addr` and browses for it on one machine, with loopback multicast enabled so
    /// the test does not depend on the machine having a LAN interface.
    async fn advertise_and_browse(addr: IpAddr) {
        let host_id = Uuid::new_v4();
        let name = format!("renderd-test-{}", &host_id.simple().to_string()[..8]);
        let mut txt = HashMap::new();
        txt.insert("fps".to_string(), "60".to_string());
        let record = ServiceRecord {
            host_id,
            name: name.clone(),
            addr,
            port: 45331,
            txt,
        };

        let mut browser = MdnsBrowser::new().with_loopback(true);
        let mut rx = browser.start_browse().unwrap();
        let mut advertiser = MdnsAdvertiser::new().with_loopback(true);
        advertiser.register(&record).unwrap();

        let found = tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(ev) = rx.recv().await {
                if let DiscoveryEvent::Found(r) = ev {
                    if r.host_id == host_id {
                        return Some(r);
                    }
                }
            }
            None
        })
        .await
        .expect("timed out waiting for the advertised host")
        .expect("browser channel closed");

        assert_eq!(found.name, name);
        assert_eq!(found.port, 45331);
        assert_eq!(found.txt["fps"], "60");
        assert_eq!(found.txt["version"], "1");
        assert!(!found.addr.is_unspecified());

        advertiser.unregister().unwrap();
        let lost = tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(ev) = rx.recv().await {
                if ev == DiscoveryEvent::Lost(host_id) {
                    return true;
                }
            }
            false
        })
        .await
        .expect("timed out waiting for the goodbye");
        assert!(lost);
        browser.stop_browse().unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_loopback_advertise_and_browse_explicit_address() {
        advertise_and_browse("127.0.0.1".parse().unwrap()).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_loopback_advertise_and_browse_unspecified_address() {
        // The host passes 0.0.0.0, so the daemon must fill in the real interface addresses.
        advertise_and_browse(IpAddr::V4(Ipv4Addr::UNSPECIFIED)).await;
    }
}
