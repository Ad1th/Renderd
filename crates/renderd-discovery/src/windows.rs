//! `Win32` `DnsService` mDNS advertisement and browsing backend.

#![cfg(target_os = "windows")]

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use tokio::sync::mpsc::{channel, Receiver, Sender};
use uuid::Uuid;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::NetworkManagement::Dns::{
    DnsServiceBrowse, DnsServiceBrowseCancel, DnsServiceDeRegister, DnsServiceFreeInstance,
    DnsServiceRegister, DNS_RECORDW, DNS_SERVICE_BROWSE_REQUEST, DNS_SERVICE_BROWSE_REQUEST_0,
    DNS_SERVICE_CANCEL, DNS_SERVICE_INSTANCE, DNS_SERVICE_REGISTER_REQUEST,
};
use windows::Win32::System::SystemInformation::{ComputerNameDnsHostname, GetComputerNameExW};

use crate::error::DiscoveryError;
use crate::record::{DiscoveryEvent, ServiceRecord};
use crate::traits::{Advertiser, Browser};
use crate::txt::{decode_txt, encode_txt};

/// `Win32` mDNS advertiser using Windows `DnsServiceRegister`.
#[derive(Debug, Default)]
pub struct WinDnsAdvertiser {
    registration: Option<Box<Registration>>,
}

/// Everything `DnsServiceRegister` holds a pointer into while a service is
/// advertised.
///
/// `instance` points into the other fields, so they live and die together.
/// All sit behind one `Box`, which keeps their addresses fixed however the
/// advertiser itself is moved (#140).
#[derive(Debug)]
struct Registration {
    instance_name: Vec<u16>,
    host_name: Vec<u16>,
    /// What `keys` and `values` point into: a key, its value, the next key.
    txt: Vec<Vec<u16>>,
    keys: Vec<PWSTR>,
    values: Vec<PWSTR>,
    instance: DNS_SERVICE_INSTANCE,
}

impl Registration {
    // Boxed on purpose: the pointers are taken after the buffers have their
    // final heap address, and must not move afterwards.
    #[allow(clippy::unnecessary_box_returns)]
    fn new(name: &str, host: &str, port: u16, txt: &[(String, String)]) -> Box<Self> {
        let mut reg = Box::new(Self {
            instance_name: to_utf16(name),
            host_name: to_utf16(host),
            txt: txt
                .iter()
                .flat_map(|(key, value)| [to_utf16(key), to_utf16(value)])
                .collect(),
            keys: Vec::new(),
            values: Vec::new(),
            instance: DNS_SERVICE_INSTANCE::default(),
        });
        for pair in reg.txt.chunks_exact_mut(2) {
            reg.keys.push(PWSTR(pair[0].as_mut_ptr()));
            reg.values.push(PWSTR(pair[1].as_mut_ptr()));
        }
        reg.instance.pszInstanceName = PWSTR(reg.instance_name.as_mut_ptr());
        reg.instance.pszHostName = PWSTR(reg.host_name.as_mut_ptr());
        reg.instance.wPort = port;
        reg.instance.dwPropertyCount = u32::try_from(reg.keys.len()).unwrap_or(0);
        reg.instance.keys = reg.keys.as_mut_ptr();
        reg.instance.values = reg.values.as_mut_ptr();
        reg
    }

    fn request(&mut self, context: *mut std::ffi::c_void) -> DNS_SERVICE_REGISTER_REQUEST {
        DNS_SERVICE_REGISTER_REQUEST {
            Version: 1,
            pServiceInstance: &mut self.instance,
            pRegisterCompletionCallback: Some(register_complete),
            pQueryContext: context,
            ..Default::default()
        }
    }
}

/// Completion callback for `DnsServiceRegister` and `DnsServiceDeRegister`.
///
/// # SAFETY
/// Called by `dnsapi.dll`. `pinstance`, when set, is a copy Windows made for
/// the caller to free. `pquerycontext`, when set, is a `Box<Registration>`
/// leaked by [`WinDnsAdvertiser::unregister`] that only this callback frees.
unsafe extern "system" fn register_complete(
    status: u32,
    pquerycontext: *const std::ffi::c_void,
    pinstance: *const DNS_SERVICE_INSTANCE,
) {
    // Only de-registering passes a context.
    if status != 0 && pquerycontext.is_null() {
        tracing::warn!(
            status,
            "Windows did not announce this computer on the network"
        );
    }
    if !pinstance.is_null() {
        DnsServiceFreeInstance(pinstance);
    }
    if !pquerycontext.is_null() {
        drop(Box::from_raw(
            pquerycontext.cast_mut().cast::<Registration>(),
        ));
    }
}

// SAFETY: the raw pointers in `Registration` point only into its own heap
// buffers, which nothing else aliases.
#[allow(clippy::non_send_fields_in_send_ty)]
unsafe impl Send for Registration {}
unsafe impl Sync for Registration {}

impl WinDnsAdvertiser {
    /// Creates a new [`WinDnsAdvertiser`] instance.
    #[must_use]
    pub const fn new() -> Self {
        Self { registration: None }
    }
}

/// `DNS_REQUEST_PENDING`: the call was accepted and will complete through its
/// callback.
const DNS_REQUEST_PENDING: u32 = 9506;

/// The name this computer answers to on the local network, such as
/// `Studio-PC.local`. Windows itself answers when others ask for the address
/// behind it.
fn local_host_name() -> Result<String, DiscoveryError> {
    let mut name = [0u16; 256];
    let mut len = 256;
    // SAFETY: `name` has room for `len` characters, and `len` comes back as
    // the length of the name.
    unsafe { GetComputerNameExW(ComputerNameDnsHostname, PWSTR(name.as_mut_ptr()), &mut len) }
        .map_err(|e| {
            DiscoveryError::ServiceRegistrationFailed(format!(
                "Windows did not say what this computer is called: {e}"
            ))
        })?;
    let name = String::from_utf16_lossy(&name[..usize::try_from(len).unwrap_or(0)]);
    Ok(format!("{name}.local"))
}

fn to_utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn pwstr_to_string(ptr: *const u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Dereferences raw UTF-16 pointer up to null terminator.
    unsafe {
        let mut len = 0;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        if len == 0 {
            return None;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        String::from_utf16(slice).ok()
    }
}

/// Live browse sessions, keyed by the id passed to Windows as the query
/// context.
///
/// `DnsServiceBrowseCancel` does not wait for callbacks already running on a
/// Windows worker thread, so the context must never be a pointer that
/// `stop_browse` frees (#142). It is a plain number instead: a callback that
/// fires after `stop_browse` finds no entry and does nothing.
fn browse_sessions() -> &'static Mutex<HashMap<usize, Sender<DiscoveryEvent>>> {
    static SESSIONS: OnceLock<Mutex<HashMap<usize, Sender<DiscoveryEvent>>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Source of browse session ids. Starts at 1 so no id is a null context.
static NEXT_BROWSE_ID: AtomicUsize = AtomicUsize::new(1);

/// The sender for browse session `id`, if that session is still live.
fn browse_sender(id: usize) -> Option<Sender<DiscoveryEvent>> {
    browse_sessions()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&id)
        .cloned()
}

/// Asynchronous callback invoked by Windows `DnsServiceBrowse` when mDNS services appear/update.
///
/// # SAFETY
/// Called by Win32 DNS API runtime (`dnsapi.dll`). `pquerycontext` is a browse
/// session id, not a pointer, and is never dereferenced. `pdnsrecord` points to
/// a linked list of `DNS_RECORDW` structures.
unsafe extern "system" fn browse_callback(
    status: u32,
    pquerycontext: *const std::ffi::c_void,
    pdnsrecord: *const DNS_RECORDW,
) {
    if status != 0 || pdnsrecord.is_null() {
        return;
    }
    let Some(tx) = browse_sender(pquerycontext as usize) else {
        // Browsing was stopped; this is a late callback.
        return;
    };

    let mut curr = pdnsrecord;
    let mut discovered_name: Option<String> = None;
    let mut discovered_port: Option<u16> = None;
    let mut discovered_addrs: Vec<IpAddr> = Vec::new();
    let mut txt = HashMap::new();

    while !curr.is_null() {
        let rec = &*curr;

        if discovered_name.is_none() && !rec.pName.0.is_null() {
            if let Some(s) = pwstr_to_string(rec.pName.0) {
                if !s.is_empty() {
                    discovered_name = Some(s);
                }
            }
        }

        match rec.wType {
            // PTR record (12)
            12 => {
                let ptr_data = rec.Data.PTR;
                if !ptr_data.pNameHost.0.is_null() {
                    if let Some(host_name) = pwstr_to_string(ptr_data.pNameHost.0) {
                        let clean_name = host_name
                            .strip_suffix("._renderd._udp.local")
                            .unwrap_or(&host_name)
                            .to_string();
                        discovered_name = Some(clean_name);
                    }
                }
            }
            // SRV record (33)
            33 => {
                let srv_data = rec.Data.SRV;
                discovered_port = Some(srv_data.wPort);
                if discovered_name.is_none() && !srv_data.pNameTarget.0.is_null() {
                    if let Some(target_name) = pwstr_to_string(srv_data.pNameTarget.0) {
                        let clean_name = target_name
                            .strip_suffix(".local")
                            .unwrap_or(&target_name)
                            .to_string();
                        discovered_name = Some(clean_name);
                    }
                }
            }
            // TXT record (16)
            16 => {
                let count = usize::try_from(rec.Data.TXT.dwStringCount).unwrap_or(0);
                // The array has `dwStringCount` entries, though its type says one.
                let first = std::ptr::addr_of!((*curr).Data.TXT.pStringArray).cast::<PWSTR>();
                let pairs: Vec<String> = (0..count)
                    .filter_map(|i| pwstr_to_string((*first.add(i)).0))
                    .collect();
                txt = decode_txt(pairs.iter().map(|pair| {
                    pair.split_once('=')
                        .map_or((pair.as_str(), None), |(key, value)| {
                            (key, Some(value.as_bytes()))
                        })
                }));
            }
            // A record (1)
            1 => {
                let a_data = rec.Data.A;
                let ip_bytes = a_data.IpAddress.to_ne_bytes();
                discovered_addrs.push(IpAddr::V4(Ipv4Addr::from(ip_bytes)));
            }
            // AAAA record (28)
            28 => {
                let aaaa_data = rec.Data.AAAA;
                let ip6_bytes = aaaa_data.Ip6Address.IP6Byte;
                discovered_addrs.push(IpAddr::V6(std::net::Ipv6Addr::from(ip6_bytes)));
            }
            _ => {}
        }

        curr = rec.pNext;
    }

    if let Some(addr) = crate::record::select_best_address(&discovered_addrs) {
        let name = discovered_name.unwrap_or_else(|| "renderd-host".to_string());
        let port = discovered_port.unwrap_or(4433);
        let host_id = Uuid::new_v5(&Uuid::NAMESPACE_DNS, name.as_bytes());

        let record = ServiceRecord {
            host_id,
            name,
            addr,
            port,
            txt,
        };

        let _ = tx.try_send(DiscoveryEvent::Found(record));
    }
}

impl Advertiser for WinDnsAdvertiser {
    fn register(&mut self, record: &crate::record::ServiceRecord) -> Result<(), DiscoveryError> {
        self.unregister()?;

        // Without a host name Windows refuses (error 14), and others would
        // not know which computer to ask for the address.
        let mut reg = Registration::new(
            &format!("{}._renderd._udp.local", record.name),
            &local_host_name()?,
            record.port,
            &encode_txt(record),
        );
        let request = reg.request(std::ptr::null_mut());

        // SAFETY: `request` points into `reg`, which is kept in `self` for as
        // long as the service is registered.
        let status = unsafe { DnsServiceRegister(&request, None) };
        if status != 0 && status != DNS_REQUEST_PENDING {
            return Err(DiscoveryError::ServiceRegistrationFailed(format!(
                "DnsServiceRegister failed with error code {status}"
            )));
        }

        self.registration = Some(reg);
        Ok(())
    }

    fn unregister(&mut self) -> Result<(), DiscoveryError> {
        let Some(reg) = self.registration.take() else {
            return Ok(());
        };
        // De-registration finishes on a Windows thread pool thread, which may
        // still read the instance after this call returns. Hand the buffers to
        // the completion callback to free, and free them here only if Windows
        // refused the request outright and so will never call back.
        let reg = Box::into_raw(reg);
        // SAFETY: `reg` is a live, uniquely owned allocation.
        let request = unsafe { (*reg).request(reg.cast()) };
        // SAFETY: `request` and everything it points to stay valid until the
        // completion callback frees `reg`.
        let status = unsafe { DnsServiceDeRegister(&request, None) };
        // Success is reported as pending. Anything other than pending or 0 is
        // an error code, and then no callback is coming; on 0 the callback may
        // still run, so the buffers are left to it.
        if status != DNS_REQUEST_PENDING && status != 0 {
            // SAFETY: no callback is coming, so this is the only owner.
            drop(unsafe { Box::from_raw(reg) });
        }
        Ok(())
    }
}

impl Drop for WinDnsAdvertiser {
    fn drop(&mut self) {
        let _ = self.unregister();
    }
}

/// `Win32` mDNS browser using Windows `DnsServiceBrowse`.
#[derive(Debug, Default)]
pub struct WinDnsBrowser {
    /// Boxed: Windows keeps the address it was given and writes to it while
    /// the browse runs, so the handle must not live on the stack or move.
    cancel: Option<Box<DNS_SERVICE_CANCEL>>,
    session_id: Option<usize>,
    query_buf: Vec<u16>,
}

// SAFETY: DNS_SERVICE_CANCEL is an opaque handle Windows accepts from any
// thread, and nothing else here is shared.
#[allow(clippy::non_send_fields_in_send_ty)]
unsafe impl Send for WinDnsBrowser {}
unsafe impl Sync for WinDnsBrowser {}

impl WinDnsBrowser {
    /// Creates a new [`WinDnsBrowser`] instance.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            cancel: None,
            session_id: None,
            query_buf: Vec::new(),
        }
    }
}

impl Browser for WinDnsBrowser {
    fn start_browse(&mut self) -> Result<Receiver<DiscoveryEvent>, DiscoveryError> {
        self.stop_browse()?;

        let (tx, rx) = channel(32);
        let session_id = NEXT_BROWSE_ID.fetch_add(1, Ordering::Relaxed);
        browse_sessions()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(session_id, tx);

        let query_u16 = to_utf16("_renderd._udp.local");
        let mut cancel_handle = Box::new(DNS_SERVICE_CANCEL::default());

        let request = DNS_SERVICE_BROWSE_REQUEST {
            Version: 1,
            InterfaceIndex: 0,
            QueryName: PCWSTR(query_u16.as_ptr()),
            Anonymous: DNS_SERVICE_BROWSE_REQUEST_0 {
                pBrowseCallback: Some(browse_callback),
            },
            // An id, not a pointer: see `browse_sessions`.
            pQueryContext: session_id as *mut std::ffi::c_void,
        };

        // SAFETY: DnsServiceBrowse initiates mDNS discovery using Win32 DNS API.
        let status = unsafe { DnsServiceBrowse(&request, &mut *cancel_handle) };
        if status != 0 && u32::from_ne_bytes(status.to_ne_bytes()) != DNS_REQUEST_PENDING {
            browse_sessions()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&session_id);
            return Err(DiscoveryError::BrowseFailed(format!(
                "DnsServiceBrowse failed with error code {status}"
            )));
        }

        self.cancel = Some(cancel_handle);
        self.session_id = Some(session_id);
        self.query_buf = query_u16;

        Ok(rx)
    }

    fn stop_browse(&mut self) -> Result<(), DiscoveryError> {
        if let Some(cancel) = self.cancel.take() {
            // SAFETY: DnsServiceBrowseCancel cancels active DnsServiceBrowse query.
            unsafe {
                let _ = DnsServiceBrowseCancel(&*cancel);
            }
        }
        if let Some(session_id) = self.session_id.take() {
            // Dropping the sender closes the receiver. A callback still in
            // flight already holds its own clone, so this frees nothing it
            // can still touch.
            browse_sessions()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&session_id);
        }
        self.query_buf.clear();
        Ok(())
    }
}

impl Drop for WinDnsBrowser {
    fn drop(&mut self) {
        let _ = self.stop_browse();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(n: u32) -> ServiceRecord {
        ServiceRecord {
            host_id: Uuid::new_v4(),
            name: format!("renderd-test-{n}"),
            addr: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 4433,
            txt: HashMap::new(),
        }
    }

    /// The instance name must stay valid while registered, and moving the
    /// advertiser must not move it (#140).
    #[test]
    fn test_name_buffer_is_owned_and_pinned() {
        let txt = [("label".to_string(), "Studio PC".to_string())];
        let reg = Registration::new("renderd-x._renderd._udp.local", "pc.local", 4433, &txt);
        let name_ptr = reg.instance.pszInstanceName.0;
        assert_eq!(name_ptr, reg.instance_name.as_ptr().cast_mut());
        let moved = [reg];
        let instance = &moved[0].instance;
        assert_eq!(instance.pszInstanceName.0, name_ptr);
        // The pointers are into the buffers of `moved[0]`, still alive.
        let read = |ptr: PWSTR| pwstr_to_string(ptr.0).unwrap();
        assert_eq!(
            read(instance.pszInstanceName),
            "renderd-x._renderd._udp.local"
        );
        assert_eq!(read(instance.pszHostName), "pc.local");
        assert_eq!(instance.dwPropertyCount, 1);
        // SAFETY: both arrays have the one entry `dwPropertyCount` says.
        let (key, value) = unsafe { (*instance.keys, *instance.values) };
        assert_eq!(
            (read(key), read(value)),
            ("label".into(), "Studio PC".into())
        );
    }

    /// A callback that arrives after `stop_browse` finds no session and does
    /// nothing, and a stopped browse closes its receiver (#142).
    #[test]
    fn test_late_browse_callback_is_ignored() {
        let mut browser = WinDnsBrowser::new();
        let Ok(mut rx) = browser.start_browse() else {
            eprintln!("mDNS browsing unavailable on this machine");
            return;
        };
        let id = browser.session_id.expect("live session");
        assert!(browse_sender(id).is_some());

        browser.stop_browse().unwrap();
        assert!(browse_sender(id).is_none());
        // Every clone of the sender is gone, so the channel reports closed.
        assert!(matches!(
            rx.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)
        ));

        // A stale callback with real record data must be a no-op.
        let mut name = to_utf16("renderd-late._renderd._udp.local");
        let mut rec = DNS_RECORDW {
            wType: 1,
            pName: windows::core::PWSTR(name.as_mut_ptr()),
            ..Default::default()
        };
        rec.Data.A.IpAddress = u32::from_ne_bytes([192, 168, 1, 9]);
        // SAFETY: `rec` and `name` outlive the call; the context is an id.
        unsafe { browse_callback(0, id as *const std::ffi::c_void, &rec) };
    }

    /// Rapid start and stop cycles leave no live sessions behind.
    #[test]
    fn test_rapid_start_stop_browse() {
        let mut browser = WinDnsBrowser::new();
        let mut ids = Vec::new();
        for _ in 0..200 {
            if browser.start_browse().is_err() {
                eprintln!("mDNS browsing unavailable on this machine");
                return;
            }
            ids.push(browser.session_id.unwrap());
            browser.stop_browse().unwrap();
        }
        drop(browser);
        assert!(ids.iter().all(|id| browse_sender(*id).is_none()));
    }

    /// What another computer needs to connect: the address, the port, and the
    /// name people gave this one.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_an_announced_host_is_found_with_its_address_port_and_name() {
        let mut host = record(std::process::id());
        host.port = 45331;
        host.txt
            .insert("label".to_string(), "Studio PC".to_string());
        let mut adv = WinDnsAdvertiser::new();
        adv.register(&host).unwrap();
        let mut browser = WinDnsBrowser::new();
        let mut rx = browser.start_browse().unwrap();

        let found = tokio::time::timeout(std::time::Duration::from_secs(20), async {
            loop {
                match rx.recv().await.expect("browsing stopped") {
                    DiscoveryEvent::Found(found) if found.name == host.name => return found,
                    other => eprintln!("also seen: {other:?}"),
                }
            }
        })
        .await
        .expect("the host was not found in 20 seconds");

        assert_eq!(found.port, 45331);
        assert_eq!(
            found.txt.get("label").map(String::as_str),
            Some("Studio PC")
        );
        assert!(crate::address_score(&found.addr) > 1, "{:?}", found.addr);
    }

    /// Register, re-register, unregister and drop in a loop without faults.
    #[test]
    fn test_register_unregister_cycles() {
        let mut adv = WinDnsAdvertiser::new();
        for n in 0..50 {
            adv.register(&record(n)).unwrap();
            if n % 2 == 0 {
                adv.unregister().unwrap();
            }
        }
        let moved = Box::new(adv);
        drop(moved);
        // Give pending de-registration callbacks time to run and free.
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}
