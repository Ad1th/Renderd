//! macOS Bonjour (`dns_sd.h`) service advertisement and discovery backend.

#![cfg(target_os = "macos")]

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_short, c_uint, c_void, CStr, CString};
use std::net::IpAddr;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::ptr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{channel, Receiver, Sender};
use uuid::Uuid;

use crate::error::DiscoveryError;
use crate::record::{select_best_address, DiscoveryEvent, ServiceRecord};
use crate::traits::{Advertiser, Browser};
use crate::txt::{decode_txt, encode_txt, split_txt};

type DNSServiceRef = *mut c_void;
type DNSServiceFlags = u32;
type DNSServiceErrorType = i32;

#[derive(Debug, Clone, Copy)]
struct SendDNSServiceRef(usize);

impl SendDNSServiceRef {
    #[inline]
    const fn as_ptr(self) -> DNSServiceRef {
        self.0 as DNSServiceRef
    }
}

const SERVICE_TYPE: &str = "_renderd._udp";

/// `kDNSServiceFlagsMoreComing`: more answers are ready to be read.
const FLAG_MORE_COMING: DNSServiceFlags = 0x1;

/// `kDNSServiceFlagsAdd`: this answer appeared, rather than went away.
const FLAG_ADD: DNSServiceFlags = 0x2;

/// `kDNSServiceProtocol_IPv4 | kDNSServiceProtocol_IPv6`.
const PROTOCOL_BOTH: u32 = 0x3;

/// `POLLIN` in `poll.h`.
const POLL_IN: c_short = 0x1;

/// How long a computer that was found may take to say where it is.
const LOCATE_WAIT: Duration = Duration::from_secs(5);

/// How much longer to wait for an IPv4 address once there is an IPv6 one.
const IPV4_WAIT: Duration = Duration::from_millis(300);

type ResolveReply = unsafe extern "C" fn(
    DNSServiceRef,
    DNSServiceFlags,
    u32,
    DNSServiceErrorType,
    *const c_char,
    *const c_char,
    u16,
    u16,
    *const u8,
    *mut c_void,
);

type AddressReply = unsafe extern "C" fn(
    DNSServiceRef,
    DNSServiceFlags,
    u32,
    DNSServiceErrorType,
    *const c_char,
    *const u8,
    u32,
    *mut c_void,
);

/// `struct pollfd` in `poll.h`.
#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

#[link(name = "System", kind = "framework")]
extern "C" {
    fn DNSServiceRegister(
        sdRef: *mut DNSServiceRef,
        flags: DNSServiceFlags,
        interfaceIndex: u32,
        name: *const c_char,
        regtype: *const c_char,
        domain: *const c_char,
        host: *const c_char,
        port: u16,
        txtLen: u16,
        txtRecord: *const c_void,
        callBack: Option<
            unsafe extern "C" fn(
                DNSServiceRef,
                DNSServiceFlags,
                DNSServiceErrorType,
                *const c_char,
                *const c_char,
                *const c_char,
                *mut c_void,
            ),
        >,
        context: *mut c_void,
    ) -> DNSServiceErrorType;

    fn DNSServiceBrowse(
        sdRef: *mut DNSServiceRef,
        flags: DNSServiceFlags,
        interfaceIndex: u32,
        regtype: *const c_char,
        domain: *const c_char,
        callBack: Option<
            unsafe extern "C" fn(
                DNSServiceRef,
                DNSServiceFlags,
                u32,
                DNSServiceErrorType,
                *const c_char,
                *const c_char,
                *const c_char,
                *mut c_void,
            ),
        >,
        context: *mut c_void,
    ) -> DNSServiceErrorType;

    fn DNSServiceResolve(
        sdRef: *mut DNSServiceRef,
        flags: DNSServiceFlags,
        interfaceIndex: u32,
        name: *const c_char,
        regtype: *const c_char,
        domain: *const c_char,
        callBack: ResolveReply,
        context: *mut c_void,
    ) -> DNSServiceErrorType;

    fn DNSServiceGetAddrInfo(
        sdRef: *mut DNSServiceRef,
        flags: DNSServiceFlags,
        interfaceIndex: u32,
        protocol: u32,
        hostname: *const c_char,
        callBack: AddressReply,
        context: *mut c_void,
    ) -> DNSServiceErrorType;

    fn DNSServiceRefSockFD(sdRef: DNSServiceRef) -> c_int;
    fn poll(fds: *mut PollFd, nfds: c_uint, timeout: c_int) -> c_int;
    fn DNSServiceProcessResult(sdRef: DNSServiceRef) -> DNSServiceErrorType;
    fn DNSServiceRefDeallocate(sdRef: DNSServiceRef);
}

/// Bonjour service advertiser using macOS system `dns_sd.h`.
#[derive(Debug, Default)]
pub struct BonjourAdvertiser {
    sd_ref: Option<SendDNSServiceRef>,
}

impl BonjourAdvertiser {
    /// Creates a new [`BonjourAdvertiser`] instance.
    #[must_use]
    pub const fn new() -> Self {
        Self { sd_ref: None }
    }
}

impl Advertiser for BonjourAdvertiser {
    fn register(&mut self, record: &ServiceRecord) -> Result<(), DiscoveryError> {
        self.unregister()?;

        let regtype = CString::new(SERVICE_TYPE)
            .map_err(|e| DiscoveryError::ServiceRegistrationFailed(e.to_string()))?;
        let name = CString::new(record.name.as_str())
            .map_err(|e| DiscoveryError::ServiceRegistrationFailed(e.to_string()))?;

        let mut txt_bytes = Vec::new();
        let mut add_txt = |key: &str, val: &str| {
            let item = format!("{key}={val}");
            let bytes = item.as_bytes();
            if let Ok(len) = u8::try_from(bytes.len()) {
                txt_bytes.push(len);
                txt_bytes.extend_from_slice(bytes);
            }
        };

        for (k, v) in encode_txt(record) {
            add_txt(&k, &v);
        }

        let port_be = record.port.to_be();
        let mut sd_ref: DNSServiceRef = ptr::null_mut();

        // SAFETY: Calling C DNSServiceRegister with null-terminated strings and valid TXT buffer.
        let err = unsafe {
            DNSServiceRegister(
                &mut sd_ref,
                0,
                0,
                name.as_ptr(),
                regtype.as_ptr(),
                ptr::null(),
                ptr::null(),
                port_be,
                u16::try_from(txt_bytes.len()).unwrap_or(0),
                txt_bytes.as_ptr().cast::<c_void>(),
                None,
                ptr::null_mut(),
            )
        };

        if err != 0 {
            return Err(DiscoveryError::ServiceRegistrationFailed(format!(
                "DNSServiceRegister failed with code {err}"
            )));
        }

        self.sd_ref = Some(SendDNSServiceRef(sd_ref as usize));
        Ok(())
    }

    fn unregister(&mut self) -> Result<(), DiscoveryError> {
        if let Some(send_ref) = self.sd_ref.take() {
            // SAFETY: Deallocates valid DNSServiceRef handle.
            unsafe {
                DNSServiceRefDeallocate(send_ref.as_ptr());
            }
        }
        Ok(())
    }
}

impl Drop for BonjourAdvertiser {
    fn drop(&mut self) {
        let _ = self.unregister();
    }
}

/// Bonjour service browser using macOS system `dns_sd.h`.
#[derive(Debug, Default)]
pub struct BonjourBrowser {
    /// Closing this end tells the browsing thread to stop.
    stop: Option<UnixStream>,
}

impl BonjourBrowser {
    /// Creates a new [`BonjourBrowser`] instance.
    #[must_use]
    pub const fn new() -> Self {
        Self { stop: None }
    }
}

/// Where a computer that was found is, as far as the system told so far.
#[derive(Default)]
struct Whereabouts {
    host: Option<CString>,
    port: u16,
    txt: HashMap<String, String>,
    addrs: Vec<IpAddr>,
    more_coming: bool,
}

unsafe extern "C" fn resolve_callback(
    _sd_ref: DNSServiceRef,
    _flags: DNSServiceFlags,
    _interface_index: u32,
    error_code: DNSServiceErrorType,
    _fullname: *const c_char,
    host_target: *const c_char,
    port: u16,
    txt_len: u16,
    txt_record: *const u8,
    context: *mut c_void,
) {
    if error_code != 0 || host_target.is_null() {
        return;
    }
    let found = &mut *context.cast::<Whereabouts>();
    found.host = Some(CStr::from_ptr(host_target).to_owned());
    found.port = u16::from_be(port);
    if !txt_record.is_null() {
        let raw = std::slice::from_raw_parts(txt_record, usize::from(txt_len));
        found.txt = decode_txt(split_txt(raw));
    }
}

unsafe extern "C" fn address_callback(
    _sd_ref: DNSServiceRef,
    flags: DNSServiceFlags,
    _interface_index: u32,
    error_code: DNSServiceErrorType,
    _hostname: *const c_char,
    address: *const u8,
    _ttl: u32,
    context: *mut c_void,
) {
    let found = &mut *context.cast::<Whereabouts>();
    found.more_coming = flags & FLAG_MORE_COMING != 0;
    // An error here means "no address of this kind", and the other kind may still come.
    if error_code == 0 && flags & FLAG_ADD != 0 && !address.is_null() {
        found.addrs.extend(ip_of(address));
    }
}

/// The IP address in a `struct sockaddr`: a length byte, the family, then the port and the
/// address where that family has them.
unsafe fn ip_of(address: *const u8) -> Option<IpAddr> {
    const AF_INET: u8 = 2;
    const AF_INET6: u8 = 30;
    match *address.add(1) {
        AF_INET => Some(IpAddr::from(*address.add(4).cast::<[u8; 4]>())),
        AF_INET6 => Some(IpAddr::from(*address.add(8).cast::<[u8; 16]>())),
        _ => None,
    }
}

/// Reads answers from `sd_ref` until `done` says they are enough, or for up to `wait`.
///
/// # Safety
/// `sd_ref` must be live, and so must the context its callback writes to.
unsafe fn read_answers(sd_ref: DNSServiceRef, wait: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + wait;
    while !done() {
        let left = deadline.saturating_duration_since(Instant::now());
        let mut fd = PollFd {
            fd: DNSServiceRefSockFD(sd_ref),
            events: POLL_IN,
            revents: 0,
        };
        let millis = c_int::try_from(left.as_millis()).unwrap_or(c_int::MAX);
        match poll(&mut fd, 1, millis) {
            0 => return,
            // A signal arrived. Wait for what is left of the time.
            ready if ready < 0 => {}
            _ if DNSServiceProcessResult(sd_ref) != 0 => return,
            _ => {}
        }
    }
}

/// Asks the system where the service `name` is: its address, port and TXT pairs. Blocks until
/// it answers, for up to twice [`LOCATE_WAIT`]. `None` if it cannot say.
fn locate(name: &CStr, regtype: &CStr, domain: &CStr, interface: u32) -> Option<ServiceRecord> {
    let mut found = Whereabouts::default();
    let whereabouts = ptr::addr_of_mut!(found);
    let mut sd_ref: DNSServiceRef = ptr::null_mut();

    // SAFETY: every string and `found` outlive both queries, which are over once their
    // `sd_ref` is deallocated. The callbacks run on this thread, inside `read_answers`, so
    // nothing else touches `found` while they write to it.
    unsafe {
        let err = DNSServiceResolve(
            &mut sd_ref,
            0,
            interface,
            name.as_ptr(),
            regtype.as_ptr(),
            domain.as_ptr(),
            resolve_callback,
            whereabouts.cast(),
        );
        if err != 0 {
            return None;
        }
        read_answers(sd_ref, LOCATE_WAIT, || (*whereabouts).host.is_some());
        DNSServiceRefDeallocate(sd_ref);

        let host = (*whereabouts).host.take()?;
        let err = DNSServiceGetAddrInfo(
            &mut sd_ref,
            0,
            interface,
            PROTOCOL_BOTH,
            host.as_ptr(),
            address_callback,
            whereabouts.cast(),
        );
        if err != 0 {
            return None;
        }
        read_answers(sd_ref, LOCATE_WAIT, || {
            !(*whereabouts).addrs.is_empty() && !(*whereabouts).more_coming
        });
        read_answers(sd_ref, IPV4_WAIT, || {
            (*whereabouts).addrs.is_empty() || (*whereabouts).addrs.iter().any(IpAddr::is_ipv4)
        });
        DNSServiceRefDeallocate(sd_ref);
    }

    let name = name.to_str().ok()?.to_string();
    Some(ServiceRecord {
        host_id: host_id_of(&name),
        name,
        addr: select_best_address(&found.addrs)?,
        port: found.port,
        txt: found.txt,
    })
}

/// The id of a host in the viewer's list. A goodbye only carries the name, so the id comes
/// from that.
fn host_id_of(name: &str) -> Uuid {
    Uuid::new_v5(&Uuid::NAMESPACE_DNS, name.as_bytes())
}

unsafe extern "C" fn browse_callback(
    _sd_ref: DNSServiceRef,
    flags: DNSServiceFlags,
    interface_index: u32,
    error_code: DNSServiceErrorType,
    service_name: *const c_char,
    regtype: *const c_char,
    reply_domain: *const c_char,
    context: *mut c_void,
) {
    if error_code != 0
        || context.is_null()
        || service_name.is_null()
        || regtype.is_null()
        || reply_domain.is_null()
    {
        return;
    }

    let tx = &*(context as *const Sender<DiscoveryEvent>);
    let name = CStr::from_ptr(service_name).to_owned();
    if flags & FLAG_ADD == 0 {
        if let Ok(name) = name.to_str() {
            let _ = tx.try_send(DiscoveryEvent::Lost(host_id_of(name)));
        }
        return;
    }

    // Browsing only gives a name. Asking for the address waits for the other computer, so it
    // happens on a thread of its own while this one keeps reading what browsing finds.
    let regtype = CStr::from_ptr(regtype).to_owned();
    let domain = CStr::from_ptr(reply_domain).to_owned();
    let tx = tx.clone();
    let _ = std::thread::Builder::new()
        .name("renderd-mdns-locate".to_string())
        .spawn(move || {
            if let Some(record) = locate(&name, &regtype, &domain, interface_index) {
                let _ = tx.blocking_send(DiscoveryEvent::Found(record));
            }
        });
}

/// Hands what browsing finds to its callback until the other end of `stopped` closes, then
/// frees `sd_ref`. The same thread does both, because freeing it while another thread reads
/// from it crashes.
///
/// # Safety
/// `sd_ref` must be live and used by nothing else, and its context must outlive this call.
unsafe fn browse_until(stopped: &UnixStream, sd_ref: DNSServiceRef) {
    let wait_on = |fd| PollFd {
        fd,
        events: POLL_IN,
        revents: 0,
    };
    let mut fds = [
        wait_on(DNSServiceRefSockFD(sd_ref)),
        wait_on(stopped.as_raw_fd()),
    ];
    loop {
        if poll(fds.as_mut_ptr(), 2, -1) < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if fds[1].revents != 0 || DNSServiceProcessResult(sd_ref) != 0 {
            break;
        }
    }
    DNSServiceRefDeallocate(sd_ref);
}

impl Browser for BonjourBrowser {
    fn start_browse(&mut self) -> Result<Receiver<DiscoveryEvent>, DiscoveryError> {
        self.stop_browse()?;

        let regtype =
            CString::new(SERVICE_TYPE).map_err(|e| DiscoveryError::BrowseFailed(e.to_string()))?;
        let (stop, stopped) =
            UnixStream::pair().map_err(|e| DiscoveryError::BrowseFailed(e.to_string()))?;
        let (tx, rx) = channel::<DiscoveryEvent>(32);
        let tx = Arc::new(tx);
        let mut sd_ref: DNSServiceRef = ptr::null_mut();

        // SAFETY: the context is `tx`, which the thread below keeps until browsing is over.
        // The callback only runs on that thread.
        let err = unsafe {
            DNSServiceBrowse(
                &mut sd_ref,
                0,
                0,
                regtype.as_ptr(),
                ptr::null(),
                Some(browse_callback),
                Arc::as_ptr(&tx).cast_mut().cast(),
            )
        };
        if err != 0 {
            return Err(DiscoveryError::BrowseFailed(format!(
                "DNSServiceBrowse failed with code {err}"
            )));
        }

        let sd_ref = SendDNSServiceRef(sd_ref as usize);
        std::thread::Builder::new()
            .name("renderd-mdns-browse".to_string())
            .spawn(move || {
                // SAFETY: only this thread has `sd_ref`, and `tx` is dropped after it is freed.
                unsafe { browse_until(&stopped, sd_ref.as_ptr()) };
                drop(tx);
            })
            .map_err(|e| DiscoveryError::BrowseFailed(e.to_string()))?;

        self.stop = Some(stop);
        Ok(rx)
    }

    fn stop_browse(&mut self) -> Result<(), DiscoveryError> {
        self.stop = None;
        Ok(())
    }
}

impl Drop for BonjourBrowser {
    fn drop(&mut self) {
        let _ = self.stop_browse();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bonjour_advertiser_creation() {
        let adv = BonjourAdvertiser::new();
        assert!(adv.sd_ref.is_none());
    }

    #[test]
    fn test_bonjour_browser_creation() {
        let browser = BonjourBrowser::new();
        assert!(browser.stop.is_none());
    }

    /// Stopping used to free the search while a thread was still reading from it.
    #[tokio::test]
    async fn test_browsing_stops_cleanly_many_times() {
        for _ in 0..200 {
            let mut browser = BonjourBrowser::new();
            let mut rx = browser.start_browse().unwrap();
            browser.stop_browse().unwrap();
            while rx.recv().await.is_some() {}
        }
    }

    /// The next event `pick` accepts.
    async fn next<T>(
        rx: &mut Receiver<DiscoveryEvent>,
        mut pick: impl FnMut(DiscoveryEvent) -> Option<T>,
    ) -> T {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let event = rx.recv().await.expect("browsing stopped");
                if let Some(picked) = pick(event) {
                    return picked;
                }
            }
        })
        .await
        .expect("nothing in 10 seconds")
    }

    /// `dns-sd -lo -P` stands in for another computer. It announces inside this Mac only, so
    /// nothing goes out on the network.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_a_computer_is_found_at_its_own_address_port_and_name() {
        let id = Uuid::new_v4().simple().to_string();
        let name = format!("renderd-test-{}", &id[..8]);
        let mut other = std::process::Command::new("/usr/bin/dns-sd")
            .args(["-lo", "-P", &name, SERVICE_TYPE, "local", "45331"])
            .args([&format!("{name}.local"), "192.0.2.7", "label=Studio PC"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();

        let mut browser = BonjourBrowser::new();
        let mut rx = browser.start_browse().unwrap();
        let found = next(&mut rx, |event| match event {
            DiscoveryEvent::Found(record) if record.name == name => Some(record),
            _ => None,
        })
        .await;
        other.kill().unwrap();
        other.wait().unwrap();

        assert_eq!(found.addr, "192.0.2.7".parse::<IpAddr>().unwrap());
        assert_eq!(found.port, 45331);
        assert_eq!(found.txt["label"], "Studio PC");

        next(&mut rx, |event| {
            (event == DiscoveryEvent::Lost(found.host_id)).then_some(())
        })
        .await;
    }
}
