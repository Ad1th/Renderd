//! `Win32` `DnsService` mDNS advertisement and browsing backend.

#![cfg(target_os = "windows")]

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use tokio::sync::mpsc::{channel, Receiver, Sender};
use uuid::Uuid;
use windows::core::PCWSTR;
use windows::Win32::NetworkManagement::Dns::{
    DnsServiceBrowse, DnsServiceBrowseCancel, DnsServiceDeRegister, DnsServiceFreeInstance,
    DnsServiceRegister, DNS_RECORDW, DNS_SERVICE_BROWSE_REQUEST, DNS_SERVICE_BROWSE_REQUEST_0,
    DNS_SERVICE_CANCEL, DNS_SERVICE_INSTANCE, DNS_SERVICE_REGISTER_REQUEST,
};

use crate::error::DiscoveryError;
use crate::record::{DiscoveryEvent, ServiceRecord};
use crate::traits::{Advertiser, Browser};

/// `Win32` mDNS advertiser using Windows `DnsServiceRegister`.
#[derive(Debug, Default)]
pub struct WinDnsAdvertiser {
    registration: Option<Box<Registration>>,
}

/// Everything `DnsServiceRegister` holds a pointer into while a service is
/// advertised.
///
/// `instance.pszInstanceName` points into `instance_name`, so the two live
/// and die together. Both sit behind one `Box`, which keeps their addresses
/// fixed however the advertiser itself is moved (#140).
#[derive(Debug)]
struct Registration {
    instance_name: Vec<u16>,
    instance: DNS_SERVICE_INSTANCE,
}

impl Registration {
    // Boxed on purpose: the name pointer is taken after the buffer has its
    // final heap address, and must not move afterwards.
    #[allow(clippy::unnecessary_box_returns)]
    fn new(name: &str, port: u16) -> Box<Self> {
        let mut reg = Box::new(Self {
            instance_name: to_utf16(name),
            instance: DNS_SERVICE_INSTANCE::default(),
        });
        reg.instance.pszInstanceName = windows::core::PWSTR(reg.instance_name.as_mut_ptr());
        reg.instance.wPort = port;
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
    _status: u32,
    pquerycontext: *const std::ffi::c_void,
    pinstance: *const DNS_SERVICE_INSTANCE,
) {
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
// buffer, which nothing else aliases.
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

/// Asynchronous callback invoked by Windows `DnsServiceBrowse` when mDNS services appear/update.
///
/// # SAFETY
/// Called by Win32 DNS API runtime (`dnsapi.dll`). `pquerycontext` points to a valid heap-allocated
/// `Sender<DiscoveryEvent>`. `pdnsrecord` points to a linked list of `DNS_RECORDW` structures.
unsafe extern "system" fn browse_callback(
    status: u32,
    pquerycontext: *const std::ffi::c_void,
    pdnsrecord: *const DNS_RECORDW,
) {
    if pquerycontext.is_null() {
        return;
    }

    let tx = &*(pquerycontext.cast::<Sender<DiscoveryEvent>>());

    if status != 0 || pdnsrecord.is_null() {
        return;
    }

    let mut curr = pdnsrecord;
    let mut discovered_name: Option<String> = None;
    let mut discovered_port: Option<u16> = None;
    let mut discovered_addrs: Vec<IpAddr> = Vec::new();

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
            txt: HashMap::new(),
        };

        let _ = tx.try_send(DiscoveryEvent::Found(record));
    }
}

impl Advertiser for WinDnsAdvertiser {
    fn register(&mut self, record: &crate::record::ServiceRecord) -> Result<(), DiscoveryError> {
        self.unregister()?;

        let mut reg =
            Registration::new(&format!("{}._renderd._udp.local", record.name), record.port);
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
    cancel: Option<DNS_SERVICE_CANCEL>,
    context: Option<usize>,
    query_buf: Vec<u16>,
}

unsafe impl Send for WinDnsBrowser {}
unsafe impl Sync for WinDnsBrowser {}

impl WinDnsBrowser {
    /// Creates a new [`WinDnsBrowser`] instance.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            cancel: None,
            context: None,
            query_buf: Vec::new(),
        }
    }
}

impl Browser for WinDnsBrowser {
    fn start_browse(&mut self) -> Result<Receiver<DiscoveryEvent>, DiscoveryError> {
        self.stop_browse()?;

        let (tx, rx) = channel(32);
        let tx_box = Box::new(tx);
        let context_ptr = Box::into_raw(tx_box).cast::<std::ffi::c_void>();
        let context_addr = context_ptr as usize;

        let query_u16 = to_utf16("_renderd._udp.local");
        let mut cancel_handle = DNS_SERVICE_CANCEL::default();

        let request = DNS_SERVICE_BROWSE_REQUEST {
            Version: 1,
            InterfaceIndex: 0,
            QueryName: PCWSTR(query_u16.as_ptr()),
            Anonymous: DNS_SERVICE_BROWSE_REQUEST_0 {
                pBrowseCallback: Some(browse_callback),
            },
            pQueryContext: context_ptr,
        };

        // SAFETY: DnsServiceBrowse initiates mDNS discovery using Win32 DNS API.
        let status = unsafe { DnsServiceBrowse(&request, &mut cancel_handle) };
        if status != 0 && status != 9506 {
            // SAFETY: Reclaim leaked context box on error.
            unsafe {
                let _ = Box::from_raw(context_ptr.cast::<Sender<DiscoveryEvent>>());
            }
            return Err(DiscoveryError::BrowseFailed(format!(
                "DnsServiceBrowse failed with error code {status}"
            )));
        }

        self.cancel = Some(cancel_handle);
        self.context = Some(context_addr);
        self.query_buf = query_u16;

        Ok(rx)
    }

    fn stop_browse(&mut self) -> Result<(), DiscoveryError> {
        if let Some(cancel) = self.cancel.take() {
            // SAFETY: DnsServiceBrowseCancel cancels active DnsServiceBrowse query.
            unsafe {
                let _ = DnsServiceBrowseCancel(&cancel);
            }
        }
        if let Some(context_addr) = self.context.take() {
            // SAFETY: Reclaim context box after browse cancellation.
            unsafe {
                let _ = Box::from_raw(
                    (context_addr as *mut std::ffi::c_void).cast::<Sender<DiscoveryEvent>>(),
                );
            }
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
        let reg = Registration::new("renderd-x._renderd._udp.local", 4433);
        let name_ptr = reg.instance.pszInstanceName.0;
        assert_eq!(name_ptr, reg.instance_name.as_ptr().cast_mut());
        let moved = [reg];
        assert_eq!(moved[0].instance.pszInstanceName.0, name_ptr);
        // The pointer is into `moved[0].instance_name`, still alive.
        let name = pwstr_to_string(name_ptr);
        assert_eq!(name.as_deref(), Some("renderd-x._renderd._udp.local"));
    }

    /// Register, re-register, unregister and drop in a loop without faults.
    #[test]
    fn test_register_unregister_cycles() {
        let mut adv = WinDnsAdvertiser::new();
        for n in 0..50 {
            if let Err(e) = adv.register(&record(n)) {
                eprintln!("mDNS registration unavailable on this machine: {e}");
                return;
            }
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
