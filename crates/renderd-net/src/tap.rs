//! A look at STUN answers on a socket that `quinn` owns.
//!
//! A STUN answer has to arrive on the QUIC endpoint's own UDP port, because
//! that port's public mapping is what a peer must reach. `quinn` reads every
//! packet on that socket, so [`TappedSocket`] wraps the socket `quinn` gets
//! and peeks at each received datagram. A STUN Binding answer that matches a
//! question in [`StunWatch`] is copied out. The packet still goes on to
//! `quinn`, which drops it as not QUIC, so nothing is taken from `quinn`.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, IoSliceMut};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, UdpPoller};
use tokio::sync::{oneshot, Notify};

use crate::raw::{RawSender, PUNCH_MAGIC};
use crate::stun::{self, TransactionId};

/// Gap between the first Binding request to a server and the one repeat.
const REPEAT_AFTER: Duration = Duration::from_millis(500);

/// Questions sent to STUN servers that wait for an answer.
#[derive(Debug, Default, Clone)]
pub struct StunWatch {
    inner: Arc<WatchInner>,
}

#[derive(Debug, Default)]
struct WatchInner {
    /// Number of open questions, so the receive path can skip the lock.
    open: AtomicUsize,
    waiting: Mutex<HashMap<TransactionId, oneshot::Sender<SocketAddr>>>,
    /// Whether a hole-punch packet of the other computer has arrived.
    punched: AtomicBool,
    punch: Notify,
}

impl StunWatch {
    /// Looks at one received datagram and answers the question it belongs to.
    fn inspect(&self, packet: &[u8]) {
        if packet.starts_with(PUNCH_MAGIC) {
            self.inner.punched.store(true, Ordering::Release);
            self.inner.punch.notify_waiters();
            return;
        }
        if self.inner.open.load(Ordering::Acquire) == 0 {
            return;
        }
        let Some(id) = stun::response_id(packet) else {
            return;
        };
        let sender = self
            .inner
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        if let Some(sender) = sender {
            self.inner.open.fetch_sub(1, Ordering::AcqRel);
            if let Some(addr) = stun::mapped_address(packet) {
                let _ = sender.send(addr);
            }
        }
    }

    /// Whether a hole-punch packet has arrived on this socket.
    #[must_use]
    pub fn heard_punch(&self) -> bool {
        self.inner.punched.load(Ordering::Acquire)
    }

    /// Waits for the first hole-punch packet; returns at once if one has arrived already.
    pub async fn punched(&self) {
        let arrives = self.inner.punch.notified();
        if !self.heard_punch() {
            arrives.await;
        }
    }

    fn open(&self, id: TransactionId) -> oneshot::Receiver<SocketAddr> {
        let (sender, receiver) = oneshot::channel();
        self.inner
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, sender);
        self.inner.open.fetch_add(1, Ordering::AcqRel);
        receiver
    }

    fn close(&self, id: &TransactionId) {
        let removed = self
            .inner
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
        if removed.is_some() {
            self.inner.open.fetch_sub(1, Ordering::AcqRel);
        }
    }

    /// Asks each of `servers` for this socket's public address and returns
    /// the distinct answers that came back within `wait`.
    ///
    /// Each server gets a Binding request and, if it has not answered after
    /// half a second, one repeat. A server that does not answer is skipped.
    pub async fn ask(
        &self,
        raw: &RawSender,
        servers: &[SocketAddr],
        wait: Duration,
    ) -> Vec<SocketAddr> {
        let mut questions = Vec::new();
        for &server in servers {
            let mut id = [0_u8; 12];
            if getrandom::fill(&mut id).is_err() {
                continue;
            }
            let receiver = self.open(id);
            let request = stun::binding_request(&id);
            if let Err(e) = raw.send_raw(server, &request).await {
                tracing::debug!(%server, error = %e, "STUN request not sent");
                self.close(&id);
                continue;
            }
            questions.push((server, id, request, receiver));
        }

        let deadline = tokio::time::Instant::now() + wait;
        let mut answers = Vec::new();
        for (server, id, request, mut receiver) in questions {
            let first = tokio::time::timeout(REPEAT_AFTER, &mut receiver).await;
            let answer = match first {
                Ok(Ok(addr)) => Some(addr),
                Ok(Err(_)) => None,
                Err(_) => {
                    let _ = raw.send_raw(server, &request).await;
                    tokio::time::timeout_at(deadline, receiver)
                        .await
                        .ok()
                        .and_then(Result::ok)
                }
            };
            self.close(&id);
            if let Some(addr) = answer {
                let addr = SocketAddr::new(addr.ip().to_canonical(), addr.port());
                tracing::debug!(%server, public = %addr, "STUN answer");
                if !answers.contains(&addr) {
                    answers.push(addr);
                }
            } else {
                tracing::debug!(%server, "no STUN answer");
            }
        }
        answers
    }
}

/// The socket `quinn` reads from, with a [`StunWatch`] looking at what
/// arrives.
pub struct TappedSocket {
    inner: Arc<dyn AsyncUdpSocket>,
    watch: StunWatch,
}

impl TappedSocket {
    /// Wraps `inner`, the socket the runtime made for `quinn`.
    #[must_use]
    pub fn new(inner: Arc<dyn AsyncUdpSocket>, watch: StunWatch) -> Self {
        Self { inner, watch }
    }
}

impl fmt::Debug for TappedSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TappedSocket")
            .field("inner", &self.inner)
            .finish_non_exhaustive()
    }
}

impl AsyncUdpSocket for TappedSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Arc::clone(&self.inner).create_io_poller()
    }

    fn try_send(&self, transmit: &Transmit<'_>) -> io::Result<()> {
        self.inner.try_send(transmit)
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let result = self.inner.poll_recv(cx, bufs, meta);
        if let Poll::Ready(Ok(count)) = &result {
            for (buf, meta) in bufs.iter().zip(meta.iter()).take(*count) {
                let data = &buf[..meta.len.min(buf.len())];
                let stride = meta.stride.max(1);
                for segment in data.chunks(stride) {
                    self.watch.inspect(segment);
                }
            }
        }
        result
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }

    fn max_transmit_segments(&self) -> usize {
        self.inner.max_transmit_segments()
    }

    fn max_receive_segments(&self) -> usize {
        self.inner.max_receive_segments()
    }

    fn may_fragment(&self) -> bool {
        self.inner.may_fragment()
    }
}

/// Resolves the public STUN servers to addresses this socket can reach: IPv4
/// always, IPv6 too when `ipv6` (a dual-stack socket).
pub async fn public_servers(ipv6: bool) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    for name in stun::PUBLIC_SERVERS {
        match tokio::net::lookup_host(*name).await {
            Ok(found) => {
                let found: Vec<SocketAddr> = found.collect();
                if let Some(v4) = found.iter().find(|addr| addr.is_ipv4()) {
                    out.push(*v4);
                }
                if ipv6 {
                    if let Some(v6) = found.iter().find(|addr| addr.is_ipv6()) {
                        out.push(*v6);
                    }
                }
            }
            Err(e) => tracing::debug!(server = name, error = %e, "STUN server not found"),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny STUN server: answers each Binding request with the sender's
    /// address in XOR-MAPPED-ADDRESS.
    fn fake_server() -> SocketAddr {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut buf = [0_u8; 64];
            while let Ok((n, from)) = socket.recv_from(&mut buf) {
                if n < 20 {
                    continue;
                }
                let SocketAddr::V4(from) = from else { continue };
                let cookie = stun::MAGIC_COOKIE.to_be_bytes();
                let mut answer = vec![0x01, 0x01, 0, 12];
                answer.extend_from_slice(&cookie);
                answer.extend_from_slice(&buf[8..20]);
                answer.extend_from_slice(&[0x00, 0x20, 0, 8, 0, 0x01]);
                let port = from.port() ^ u16::from_be_bytes([cookie[0], cookie[1]]);
                answer.extend_from_slice(&port.to_be_bytes());
                for (octet, key) in from.ip().octets().iter().zip(cookie) {
                    answer.push(octet ^ key);
                }
                let _ = socket.send_to(&answer, from);
            }
        });
        addr
    }

    #[tokio::test]
    async fn a_quic_endpoint_learns_its_address_from_stun() {
        let server = fake_server();
        let client = crate::QuicClient::bind_local_v4().unwrap();
        let answers = client.public_addrs(&[server], Duration::from_secs(3)).await;
        assert_eq!(answers, vec![client.local_addr().unwrap()]);
    }

    #[tokio::test]
    async fn a_silent_server_gives_no_answer() {
        let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let client = crate::QuicClient::bind_local_v4().unwrap();
        let answers = client
            .public_addrs(&[silent.local_addr().unwrap()], Duration::from_millis(800))
            .await;
        assert_eq!(answers, Vec::<SocketAddr>::new());
    }
}
