//! Raw UDP sends on the socket a QUIC endpoint already owns.
//!
//! Crossing a NAT without a VPN needs two things `quinn` does not do on its
//! own: a few throwaway packets towards the peer, so that each NAT opens a
//! mapping for the other side ("hole punching"), and a bind packet to a relay
//! when that fails. Both must leave from the *same* UDP port the QUIC
//! endpoint uses, or the mapping they open is useless.
//!
//! [`RawSender`] holds a `try_clone` of that socket. It only ever sends; it
//! never receives, so it cannot steal a packet from `quinn`. The clone is
//! non-blocking and a full send buffer is retried after a short sleep, so no
//! call here ever blocks a runtime thread.

use std::io;
use std::net::{SocketAddr, SocketAddrV6, UdpSocket};
use std::time::Duration;

use socket2::SockRef;

/// First eight bytes of every hole-punch packet.
pub const PUNCH_MAGIC: &[u8; 8] = b"RNDPUNCH";

/// Punch packets sent to each target by [`RawSender::punch`].
pub const PUNCH_PACKETS: u32 = 5;

/// Time between two rounds of punch packets (five rounds span about 2 s).
pub const PUNCH_INTERVAL: Duration = Duration::from_millis(400);

/// How many routers a faint punch packet crosses (see [`RawSender::punch_faintly`]): enough to
/// leave the home and the provider's own NAT, too few to reach another home.
pub const FAINT_HOPS: u32 = 5;

/// How many times a send that would block is retried.
const SEND_RETRIES: u32 = 20;

/// Wait between two tries of a send that would block.
const SEND_RETRY_WAIT: Duration = Duration::from_millis(5);

/// A send-only handle on a QUIC endpoint's UDP socket.
#[derive(Debug)]
pub struct RawSender {
    socket: UdpSocket,
    local_v6: bool,
}

impl RawSender {
    /// Clones `socket` for raw sends. Call this before the socket goes to `quinn`.
    ///
    /// # Errors
    /// Returns the I/O error if the socket cannot be cloned or made non-blocking.
    pub fn new(socket: &UdpSocket) -> io::Result<Self> {
        let clone = socket.try_clone()?;
        clone.set_nonblocking(true)?;
        let local_v6 = clone.local_addr()?.is_ipv6();
        Ok(Self {
            socket: clone,
            local_v6,
        })
    }

    /// Sends one datagram to `addr`.
    ///
    /// An IPv4 target is mapped to `::ffff:a.b.c.d` when the socket is a
    /// dual-stack IPv6 socket.
    ///
    /// # Errors
    /// Returns the I/O error from the socket; a full send buffer is retried a
    /// few times first.
    pub async fn send_raw(&self, addr: SocketAddr, bytes: &[u8]) -> io::Result<()> {
        let addr = self.map_target(addr);
        let mut tries = 0;
        loop {
            match self.socket.send_to(bytes, addr) {
                Ok(_) => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && tries < SEND_RETRIES => {
                    tries += 1;
                    tokio::time::sleep(SEND_RETRY_WAIT).await;
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Sends [`PUNCH_PACKETS`] hole-punch packets to each of `targets`, one
    /// round every [`PUNCH_INTERVAL`].
    ///
    /// Each packet is [`PUNCH_MAGIC`] followed by eight random bytes. This is
    /// best effort: a failed send is logged and the rest go on.
    pub async fn punch(&self, targets: &[SocketAddr]) {
        for round in 0..PUNCH_PACKETS {
            if round > 0 {
                tokio::time::sleep(PUNCH_INTERVAL).await;
            }
            for &target in targets {
                let packet = punch_packet();
                if let Err(e) = self.send_raw(target, &packet).await {
                    tracing::debug!(%target, error = %e, "hole punch packet not sent");
                }
            }
        }
    }

    /// Like [`Self::punch`], but the packets expire on the way, after [`FAINT_HOPS`] routers.
    ///
    /// They open this side's NAT and never arrive. Some routers remember a packet that nobody
    /// inside asked for, and then give their own computer another port towards its sender. So the
    /// side that sends first must not be heard before the other one has sent too.
    pub async fn punch_faintly(&self, targets: &[SocketAddr]) {
        for round in 0..PUNCH_PACKETS {
            if round > 0 {
                tokio::time::sleep(PUNCH_INTERVAL).await;
            }
            for &target in targets {
                if let Err(e) = self.send_faintly(target, &punch_packet()) {
                    tracing::debug!(%target, error = %e, "faint punch packet not sent");
                }
            }
        }
    }

    /// Sends one packet with a short life. The socket is `quinn`'s too, so the limit is put back
    /// right after the send, with no wait in between.
    fn send_faintly(&self, target: SocketAddr, bytes: &[u8]) -> io::Result<()> {
        let usual = self.hop_limit()?;
        self.set_hop_limit(FAINT_HOPS)?;
        let sent = self.socket.send_to(bytes, self.map_target(target));
        self.set_hop_limit(usual)?;
        sent.map(drop)
    }

    fn hop_limit(&self) -> io::Result<u32> {
        let socket = SockRef::from(&self.socket);
        if self.local_v6 {
            socket.unicast_hops_v6()
        } else {
            socket.ttl_v4()
        }
    }

    /// Sets how many routers a packet crosses, for IPv6 and for the IPv4 packets of a dual-stack
    /// socket. macOS has one setting for both and refuses the second call.
    fn set_hop_limit(&self, hops: u32) -> io::Result<()> {
        let socket = SockRef::from(&self.socket);
        if self.local_v6 {
            let _ = socket.set_ttl_v4(hops);
            socket.set_unicast_hops_v6(hops)
        } else {
            socket.set_ttl_v4(hops)
        }
    }

    const fn map_target(&self, addr: SocketAddr) -> SocketAddr {
        match addr {
            SocketAddr::V4(v4) if self.local_v6 => {
                SocketAddr::V6(SocketAddrV6::new(v4.ip().to_ipv6_mapped(), v4.port(), 0, 0))
            }
            other => other,
        }
    }
}

/// Builds one hole-punch packet: [`PUNCH_MAGIC`] and eight random bytes.
#[must_use]
pub fn punch_packet() -> [u8; 16] {
    let mut packet = [0_u8; 16];
    packet[..8].copy_from_slice(PUNCH_MAGIC);
    if let Err(e) = getrandom::fill(&mut packet[8..]) {
        tracing::debug!(error = %e, "no random bytes for the punch packet");
    }
    packet
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_punch_packets_reach_every_target() {
        let source = UdpSocket::bind("127.0.0.1:0").unwrap();
        let sender = RawSender::new(&source).unwrap();
        let a = UdpSocket::bind("127.0.0.1:0").unwrap();
        let b = UdpSocket::bind("127.0.0.1:0").unwrap();
        a.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        b.set_read_timeout(Some(Duration::from_secs(5))).unwrap();

        sender
            .punch(&[a.local_addr().unwrap(), b.local_addr().unwrap()])
            .await;

        for socket in [&a, &b] {
            let mut buf = [0_u8; 64];
            for _ in 0..PUNCH_PACKETS {
                let (n, from) = socket.recv_from(&mut buf).unwrap();
                assert_eq!(n, 16);
                assert_eq!(&buf[..8], PUNCH_MAGIC);
                assert_eq!(from, source.local_addr().unwrap());
            }
        }
    }

    #[tokio::test]
    async fn test_faint_punch_packets_leave_the_hop_limit_as_it_was() {
        for source in [
            crate::transport::bind_udp("127.0.0.1:0".parse().unwrap()).unwrap(),
            crate::transport::bind_udp_dual("0.0.0.0:0".parse().unwrap()).unwrap(),
        ] {
            let sender = RawSender::new(&source).unwrap();
            let near = UdpSocket::bind("127.0.0.1:0").unwrap();
            near.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let usual = sender.hop_limit().unwrap();
            assert_ne!(usual, FAINT_HOPS);

            sender.punch_faintly(&[near.local_addr().unwrap()]).await;

            assert_eq!(sender.hop_limit().unwrap(), usual);
            let mut buf = [0_u8; 64];
            let (n, from) = near.recv_from(&mut buf).unwrap();
            assert_eq!(n, 16);
            assert_eq!(&buf[..8], PUNCH_MAGIC);
            assert_eq!(from.port(), source.local_addr().unwrap().port());
        }
    }

    #[tokio::test]
    async fn test_send_raw_leaves_from_the_shared_port() {
        let source = UdpSocket::bind("127.0.0.1:0").unwrap();
        let sender = RawSender::new(&source).unwrap();
        let sink = UdpSocket::bind("127.0.0.1:0").unwrap();
        sink.set_read_timeout(Some(Duration::from_secs(5))).unwrap();

        sender
            .send_raw(sink.local_addr().unwrap(), b"RNDRELAY0123456789abcdef")
            .await
            .unwrap();
        let mut buf = [0_u8; 64];
        let (n, from) = sink.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"RNDRELAY0123456789abcdef");
        assert_eq!(from, source.local_addr().unwrap());
    }
}
