//! The relay data plane: one UDP socket that pairs two addresses per token
//! and forwards datagrams between them.
//!
//! The rendezvous server hands out a token for each viewer and host pair
//! (see [`RelayHandle::allocate`]). Each side sends a bind packet, the
//! 8-byte [`RELAY_BIND_MAGIC`] followed by the 16-byte token, from its
//! session port. The first two distinct source addresses that bind a token
//! become the pair, in either order. After that every datagram from one is
//! sent unchanged to the other.
//!
//! The relay never answers anyone: a bind gets no reply, and a packet from
//! an address that is not part of a paired session is dropped. So the relay
//! cannot be used to amplify traffic. It also never looks inside forwarded
//! packets; they are encrypted QUIC.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use renderd_rendezvous::protocol::RELAY_BIND_MAGIC;
use renderd_rendezvous::RelayAllocator;
use tokio::net::UdpSocket;

/// Length of a bind packet: the magic and a 16-byte token.
pub const BIND_PACKET_LEN: usize = RELAY_BIND_MAGIC.len() + TOKEN_LEN;

/// Length of a relay token.
pub const TOKEN_LEN: usize = 16;

/// Default UDP port of the relay.
pub const DEFAULT_RELAY_PORT: u16 = 7301;

/// How often expired sessions and allocations are cleared.
const SWEEP_EVERY: Duration = Duration::from_secs(1);

/// A paired session silent for this long is over (a Renderd session sends
/// keep-alives every 2 s and gives up after 10 s), so its peers may bind a
/// new token.
const REBIND_AFTER_IDLE: Duration = Duration::from_secs(10);

/// Window of the per-IP bind counter.
const BIND_WINDOW: Duration = Duration::from_secs(60);

type Token = [u8; TOKEN_LEN];

/// Limits the relay enforces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayLimits {
    /// Most paired sessions at once. A pair that would go over it is not
    /// formed, and no token is handed out while the relay is full.
    pub max_sessions: usize,
    /// Most tokens handed out and not yet paired.
    pub max_pending: usize,
    /// Bytes per second one session may forward, both directions together.
    /// Datagrams over the cap are dropped. The burst is one second's worth.
    pub session_bytes_per_sec: u64,
    /// A paired session with no forwarded datagram for this long is freed.
    pub idle_timeout: Duration,
    /// A token that is not paired within this long is freed.
    pub allocation_ttl: Duration,
    /// Largest datagram forwarded, in bytes. Larger ones are dropped.
    pub max_datagram: usize,
    /// Bind packets accepted per source IP per minute. Extra ones are dropped.
    pub binds_per_minute: u32,
    /// Most source IPs the bind counter tracks at once.
    pub max_tracked_ips: usize,
}

impl Default for RelayLimits {
    fn default() -> Self {
        Self {
            max_sessions: 64,
            max_pending: 128,
            session_bytes_per_sec: 8_000_000,
            idle_timeout: Duration::from_secs(30),
            allocation_ttl: Duration::from_secs(30),
            max_datagram: 1500,
            // A host re-sends its bind every 5 s for 30 s, a viewer sends
            // three, and many devices can share one IP behind a NAT.
            binds_per_minute: 120,
            max_tracked_ips: 16_384,
        }
    }
}

/// Session counts at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RelayStats {
    /// Tokens handed out and not yet paired.
    pub pending: usize,
    /// Sessions with both sides bound.
    pub paired: usize,
}

/// What the relay does with one datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    /// Send the datagram unchanged to this address.
    Forward(SocketAddr),
    /// The first side bound a token.
    Bound,
    /// The second side bound a token; the session is paired.
    Paired,
    /// Drop the datagram.
    Drop(DropReason),
}

/// Why a datagram was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DropReason {
    /// Larger than [`RelayLimits::max_datagram`].
    TooLarge,
    /// From an address that is not bound, and not a bind packet.
    Unbound,
    /// A bind from an address that is already bound.
    AlreadyBound,
    /// From a bound address whose session is not paired yet.
    NotPaired,
    /// A bind for a token the relay does not know or that expired.
    UnknownToken,
    /// A bind for a token that already has two sides.
    SessionFull,
    /// Pairing would go over [`RelayLimits::max_sessions`].
    TooManySessions,
    /// The source IP sent too many binds.
    BindRate,
    /// The session went over its byte rate.
    ByteRate,
}

/// Token bucket in bytes.
#[derive(Debug)]
struct Bucket {
    tokens: u64,
    last: Instant,
}

impl Bucket {
    const fn full(capacity: u64, now: Instant) -> Self {
        Self {
            tokens: capacity,
            last: now,
        }
    }

    /// Takes `bytes` if the bucket holds them, after refilling at `rate`
    /// bytes per second up to `rate`.
    fn take(&mut self, bytes: u64, rate: u64, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last).as_nanos();
        let add = elapsed.saturating_mul(u128::from(rate)) / 1_000_000_000;
        if add > 0 {
            let add = u64::try_from(add).unwrap_or(u64::MAX);
            self.tokens = self.tokens.saturating_add(add).min(rate);
            self.last = now;
        }
        if self.tokens >= bytes {
            self.tokens -= bytes;
            true
        } else {
            false
        }
    }
}

#[derive(Debug)]
struct Session {
    peers: [Option<SocketAddr>; 2],
    created: Instant,
    last_seen: Instant,
    bucket: Bucket,
}

impl Session {
    const fn paired(&self) -> bool {
        self.peers[1].is_some()
    }

    fn other(&self, from: SocketAddr) -> Option<SocketAddr> {
        match self.peers {
            [Some(a), Some(b)] if a == from => Some(b),
            [Some(a), Some(b)] if b == from => Some(a),
            _ => None,
        }
    }

    fn expired(&self, limits: &RelayLimits, now: Instant) -> bool {
        if self.paired() {
            now.saturating_duration_since(self.last_seen) >= limits.idle_timeout
        } else {
            now.saturating_duration_since(self.created) >= limits.allocation_ttl
        }
    }
}

/// The relay's state, separate from the socket so the rules can be tested
/// with chosen times.
#[derive(Debug)]
pub(crate) struct Table {
    limits: RelayLimits,
    sessions: HashMap<Token, Session>,
    peers: HashMap<SocketAddr, Token>,
    binds: HashMap<IpAddr, (Instant, u32)>,
}

impl Table {
    pub(crate) fn new(limits: RelayLimits) -> Self {
        Self {
            limits,
            sessions: HashMap::new(),
            peers: HashMap::new(),
            binds: HashMap::new(),
        }
    }

    pub(crate) fn stats(&self) -> RelayStats {
        let paired = self.sessions.values().filter(|s| s.paired()).count();
        RelayStats {
            pending: self.sessions.len() - paired,
            paired,
        }
    }

    /// Hands out a new token, or `None` when the relay is full or no random
    /// bytes are available.
    pub(crate) fn allocate(&mut self, now: Instant) -> Option<Token> {
        self.expire(now);
        let stats = self.stats();
        if stats.paired >= self.limits.max_sessions || stats.pending >= self.limits.max_pending {
            return None;
        }
        let mut token = [0_u8; TOKEN_LEN];
        getrandom::fill(&mut token).ok()?;
        if self.sessions.contains_key(&token) {
            return None;
        }
        self.sessions.insert(
            token,
            Session {
                peers: [None, None],
                created: now,
                last_seen: now,
                bucket: Bucket::full(self.limits.session_bytes_per_sec, now),
            },
        );
        Some(token)
    }

    /// Decides what to do with a datagram of `packet` from `from`.
    pub(crate) fn handle(&mut self, packet: &[u8], from: SocketAddr, now: Instant) -> Action {
        if packet.len() > self.limits.max_datagram {
            return Action::Drop(DropReason::TooLarge);
        }
        let bind = bind_token(packet);

        // The session `from` leaves if this bind for another token succeeds.
        let mut leaving = None;
        if let Some(&current) = self.peers.get(&from) {
            let Some(session) = self.sessions.get_mut(&current) else {
                self.peers.remove(&from);
                return Action::Drop(DropReason::Unbound);
            };
            if session.expired(&self.limits, now) {
                self.remove(&current);
                if bind.is_none() {
                    return Action::Drop(DropReason::Unbound);
                }
            } else if let Some(token) = bind {
                // A host keeps one port for every viewer. A token it bound
                // for a viewer that never came, or a session that is over,
                // must not keep it from binding the next viewer's token. A
                // live session is never left on a bind alone.
                let dead = !session.paired()
                    || now.saturating_duration_since(session.last_seen) >= REBIND_AFTER_IDLE;
                if token == current || !dead {
                    return Action::Drop(DropReason::AlreadyBound);
                }
                leaving = Some(current);
            } else {
                let Some(to) = session.other(from) else {
                    return Action::Drop(DropReason::NotPaired);
                };
                let len = u64::try_from(packet.len()).unwrap_or(u64::MAX);
                if !session
                    .bucket
                    .take(len, self.limits.session_bytes_per_sec, now)
                {
                    return Action::Drop(DropReason::ByteRate);
                }
                session.last_seen = now;
                return Action::Forward(to);
            }
        }

        let Some(token) = bind else {
            return Action::Drop(DropReason::Unbound);
        };
        // Check the token before counting the bind: a source address is
        // easy to forge, so counting junk binds would let anyone fill the
        // counter table and lock every real peer out.
        match self.sessions.get(&token) {
            None => return Action::Drop(DropReason::UnknownToken),
            Some(session) if session.expired(&self.limits, now) => {
                self.remove(&token);
                return Action::Drop(DropReason::UnknownToken);
            }
            Some(session) if session.paired() => return Action::Drop(DropReason::SessionFull),
            Some(_) => {}
        }
        if !self.bind_allowed(from.ip().to_canonical(), now) {
            return Action::Drop(DropReason::BindRate);
        }
        if let Some(old) = leaving {
            self.leave(&old, from);
        }
        let full = self.stats().paired >= self.limits.max_sessions;
        let Some(session) = self.sessions.get_mut(&token) else {
            return Action::Drop(DropReason::UnknownToken);
        };
        let action = match session.peers {
            [None, _] => {
                session.peers[0] = Some(from);
                Action::Bound
            }
            [Some(_), None] if full => return Action::Drop(DropReason::TooManySessions),
            [Some(_), None] => {
                session.peers[1] = Some(from);
                session.last_seen = now;
                session.bucket = Bucket::full(self.limits.session_bytes_per_sec, now);
                Action::Paired
            }
            [Some(_), Some(_)] => return Action::Drop(DropReason::SessionFull),
        };
        self.peers.insert(from, token);
        action
    }

    /// Takes `from` out of the session of `token`. A paired session is
    /// freed; an unpaired one keeps its token for the other side to bind.
    fn leave(&mut self, token: &Token, from: SocketAddr) {
        let Some(session) = self.sessions.get_mut(token) else {
            return;
        };
        if session.paired() {
            self.remove(token);
        } else {
            session.peers = [None, None];
            self.peers.remove(&from);
        }
    }

    /// Frees expired sessions and forgets old bind counters.
    pub(crate) fn expire(&mut self, now: Instant) {
        let limits = &self.limits;
        let peers = &mut self.peers;
        self.sessions.retain(|_, session| {
            let keep = !session.expired(limits, now);
            if !keep {
                for addr in session.peers.iter().flatten() {
                    peers.remove(addr);
                }
                if session.paired() {
                    tracing::debug!("Relay session ended after being idle");
                }
            }
            keep
        });
        self.binds
            .retain(|_, (start, _)| now.saturating_duration_since(*start) < BIND_WINDOW);
    }

    fn remove(&mut self, token: &Token) {
        if let Some(session) = self.sessions.remove(token) {
            for addr in session.peers.iter().flatten() {
                self.peers.remove(addr);
            }
        }
    }

    /// Counts one bind from `ip`; `false` when it is over the limit.
    fn bind_allowed(&mut self, ip: IpAddr, now: Instant) -> bool {
        if !self.binds.contains_key(&ip) && self.binds.len() >= self.limits.max_tracked_ips {
            self.binds
                .retain(|_, (start, _)| now.saturating_duration_since(*start) < BIND_WINDOW);
            if self.binds.len() >= self.limits.max_tracked_ips {
                return false;
            }
        }
        let entry = self.binds.entry(ip).or_insert((now, 0));
        if now.saturating_duration_since(entry.0) >= BIND_WINDOW {
            *entry = (now, 0);
        }
        if entry.1 >= self.limits.binds_per_minute {
            return false;
        }
        entry.1 += 1;
        true
    }
}

/// The token in `packet` if it is a bind packet.
fn bind_token(packet: &[u8]) -> Option<Token> {
    if packet.len() != BIND_PACKET_LEN || !packet.starts_with(RELAY_BIND_MAGIC) {
        return None;
    }
    packet[RELAY_BIND_MAGIC.len()..].try_into().ok()
}

fn lock(table: &Mutex<Table>) -> MutexGuard<'_, Table> {
    table.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A cheap, cloneable handle to a running [`Relay`], for handing out tokens.
#[derive(Debug, Clone)]
pub struct RelayHandle {
    table: Arc<Mutex<Table>>,
    public_addr: Option<SocketAddr>,
}

impl RelayHandle {
    /// Hands out a new token. Both sides must bind it within
    /// [`RelayLimits::allocation_ttl`]. `None` when the relay is full.
    pub fn allocate(&self) -> Option<[u8; TOKEN_LEN]> {
        lock(&self.table).allocate(Instant::now())
    }

    /// The address peers are told to send to, if one is known.
    pub const fn public_addr(&self) -> Option<SocketAddr> {
        self.public_addr
    }

    /// Session counts now.
    pub fn stats(&self) -> RelayStats {
        lock(&self.table).stats()
    }
}

impl RelayAllocator for RelayHandle {
    fn allocate(&self) -> Option<([u8; 16], SocketAddr)> {
        let addr = self.public_addr?;
        let token = Self::allocate(self)?;
        Some((token, addr))
    }
}

/// The relay: one UDP socket shared by every session.
#[derive(Debug)]
pub struct Relay {
    socket: UdpSocket,
    handle: RelayHandle,
    max_datagram: usize,
}

impl Relay {
    /// Binds the relay socket to `addr`.
    ///
    /// The public address offered to peers starts as the bound address,
    /// unless that is unspecified (such as `0.0.0.0`); then none is known
    /// and no relay is offered until [`Relay::with_public_addr`] sets one.
    ///
    /// # Errors
    /// The I/O error if the socket cannot be bound.
    pub async fn bind(addr: SocketAddr, limits: RelayLimits) -> io::Result<Self> {
        let socket = UdpSocket::bind(addr).await?;
        let local = socket.local_addr()?;
        let public_addr = (!local.ip().is_unspecified()).then_some(local);
        let max_datagram = limits.max_datagram;
        Ok(Self {
            socket,
            handle: RelayHandle {
                table: Arc::new(Mutex::new(Table::new(limits))),
                public_addr,
            },
            max_datagram,
        })
    }

    /// Sets the address peers are told to send to, such as the server's
    /// public IP and the relay port. `None` turns relay offers off.
    #[must_use]
    pub const fn with_public_addr(mut self, public_addr: Option<SocketAddr>) -> Self {
        self.handle.public_addr = public_addr;
        self
    }

    /// The address the relay socket is bound to.
    ///
    /// # Errors
    /// The I/O error if the socket address cannot be read.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// A handle for handing out tokens, such as to the rendezvous server.
    pub fn handle(&self) -> RelayHandle {
        self.handle.clone()
    }

    /// Forwards datagrams until the task is dropped.
    pub async fn run(&self) {
        let mut buf = vec![0_u8; self.max_datagram.saturating_add(1)];
        let mut sweep = tokio::time::interval(SWEEP_EVERY);
        sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                received = self.socket.recv_from(&mut buf) => {
                    let (len, from) = match received {
                        Ok(received) => received,
                        Err(e) => {
                            tracing::debug!("relay receive failed: {e}");
                            continue;
                        }
                    };
                    let packet = &buf[..len];
                    let action = lock(&self.handle.table).handle(packet, from, Instant::now());
                    match action {
                        Action::Forward(to) => {
                            if let Err(e) = self.socket.send_to(packet, to).await {
                                tracing::debug!(%to, "relay send failed: {e}");
                            }
                        }
                        Action::Paired => {
                            let stats = self.handle.stats();
                            tracing::info!(paired = stats.paired, "Relay session paired");
                        }
                        Action::Bound => tracing::debug!("relay token bound by one side"),
                        Action::Drop(reason) => tracing::trace!(?reason, "relay dropped a datagram"),
                    }
                }
                _ = sweep.tick() => lock(&self.handle.table).expire(Instant::now()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_millis(300);

    fn bind_packet(token: Token) -> Vec<u8> {
        let mut packet = RELAY_BIND_MAGIC.to_vec();
        packet.extend_from_slice(&token);
        packet
    }

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    async fn start(limits: RelayLimits) -> (SocketAddr, RelayHandle) {
        let relay = Relay::bind(addr("127.0.0.1:0"), limits).await.unwrap();
        let relay_addr = relay.local_addr().unwrap();
        let handle = relay.handle();
        tokio::spawn(async move { relay.run().await });
        (relay_addr, handle)
    }

    async fn peer() -> UdpSocket {
        UdpSocket::bind("127.0.0.1:0").await.unwrap()
    }

    async fn recv(socket: &UdpSocket) -> Option<Vec<u8>> {
        let mut buf = vec![0_u8; 4096];
        match tokio::time::timeout(WAIT, socket.recv_from(&mut buf)).await {
            Ok(Ok((len, _))) => Some(buf[..len].to_vec()),
            _ => None,
        }
    }

    /// Sends `packet` and gives the relay a moment to handle it.
    async fn send(socket: &UdpSocket, relay: SocketAddr, packet: &[u8]) {
        socket.send_to(packet, relay).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    async fn pair(relay: SocketAddr, handle: &RelayHandle) -> (UdpSocket, UdpSocket, Token) {
        let token = handle.allocate().unwrap();
        let (a, b) = (peer().await, peer().await);
        send(&a, relay, &bind_packet(token)).await;
        send(&b, relay, &bind_packet(token)).await;
        (a, b, token)
    }

    #[tokio::test]
    async fn test_pair_forwards_both_ways_unchanged() {
        let (relay, handle) = start(RelayLimits::default()).await;
        let (a, b, _) = pair(relay, &handle).await;
        assert_eq!(handle.stats().paired, 1);

        send(&a, relay, b"from a").await;
        assert_eq!(recv(&b).await.as_deref(), Some(&b"from a"[..]));
        send(&b, relay, b"from b").await;
        assert_eq!(recv(&a).await.as_deref(), Some(&b"from b"[..]));
        // The binds themselves were never forwarded or answered.
        assert_eq!(recv(&a).await, None);
    }

    #[tokio::test]
    async fn test_either_side_may_bind_first_and_rebinds_are_ignored() {
        let (relay, handle) = start(RelayLimits::default()).await;
        let token = handle.allocate().unwrap();
        let (host, viewer) = (peer().await, peer().await);
        // The host binds and re-binds before the viewer arrives.
        send(&host, relay, &bind_packet(token)).await;
        send(&host, relay, &bind_packet(token)).await;
        // Data before the pair forms goes nowhere.
        send(&host, relay, b"early").await;
        send(&viewer, relay, &bind_packet(token)).await;
        assert_eq!(handle.stats().paired, 1);
        assert_eq!(recv(&viewer).await, None);
        // A late re-bind from the host is not forwarded either.
        send(&host, relay, &bind_packet(token)).await;
        assert_eq!(recv(&viewer).await, None);
        send(&viewer, relay, b"hello").await;
        assert_eq!(recv(&host).await.as_deref(), Some(&b"hello"[..]));
    }

    #[tokio::test]
    async fn test_relay_never_answers_strangers() {
        let (relay, handle) = start(RelayLimits::default()).await;
        let stranger = peer().await;
        send(&stranger, relay, b"anything").await;
        send(&stranger, relay, &bind_packet([9; 16])).await;
        let token = handle.allocate().unwrap();
        send(&stranger, relay, &bind_packet(token)).await;
        assert_eq!(recv(&stranger).await, None);
        assert_eq!(
            handle.stats(),
            RelayStats {
                pending: 1,
                paired: 0
            }
        );
    }

    #[tokio::test]
    async fn test_a_third_address_cannot_join() {
        let (relay, handle) = start(RelayLimits::default()).await;
        let (a, b, token) = pair(relay, &handle).await;
        let third = peer().await;
        send(&third, relay, &bind_packet(token)).await;
        send(&third, relay, b"intruder").await;
        assert_eq!(recv(&a).await, None);
        assert_eq!(recv(&b).await, None);
        send(&a, relay, b"still a").await;
        assert_eq!(recv(&b).await.as_deref(), Some(&b"still a"[..]));
        assert_eq!(recv(&third).await, None);
    }

    #[tokio::test]
    async fn test_a_bound_address_cannot_join_a_second_session() {
        let (relay, handle) = start(RelayLimits::default()).await;
        let (a, b, _) = pair(relay, &handle).await;
        let other = handle.allocate().unwrap();
        let c = peer().await;
        send(&a, relay, &bind_packet(other)).await;
        send(&c, relay, &bind_packet(other)).await;
        // `c` bound alone; `a` stays in its first session.
        assert_eq!(
            handle.stats(),
            RelayStats {
                pending: 1,
                paired: 1
            }
        );
        send(&c, relay, b"to nobody").await;
        assert_eq!(recv(&a).await, None);
        send(&a, relay, b"to b").await;
        assert_eq!(recv(&b).await.as_deref(), Some(&b"to b"[..]));
    }

    #[tokio::test]
    async fn test_bind_must_be_exactly_24_bytes() {
        let (relay, handle) = start(RelayLimits::default()).await;
        let token = handle.allocate().unwrap();
        let (a, b) = (peer().await, peer().await);
        let mut long = bind_packet(token);
        long.push(0);
        send(&a, relay, &long).await;
        send(&a, relay, &bind_packet(token)[..23]).await;
        assert_eq!(
            handle.stats(),
            RelayStats {
                pending: 1,
                paired: 0
            }
        );
        send(&a, relay, &bind_packet(token)).await;
        send(&b, relay, &bind_packet(token)).await;
        assert_eq!(handle.stats().paired, 1);
    }

    #[tokio::test]
    async fn test_oversized_datagrams_are_dropped() {
        let limits = RelayLimits {
            max_datagram: 100,
            ..RelayLimits::default()
        };
        let (relay, handle) = start(limits).await;
        let (a, b, _) = pair(relay, &handle).await;
        send(&a, relay, &[1; 101]).await;
        assert_eq!(recv(&b).await, None);
        send(&a, relay, &[1; 100]).await;
        assert_eq!(recv(&b).await.map(|p| p.len()), Some(100));
    }

    #[tokio::test]
    async fn test_full_relay_hands_out_no_tokens() {
        let limits = RelayLimits {
            max_sessions: 1,
            max_pending: 2,
            ..RelayLimits::default()
        };
        let (relay, handle) = start(limits).await;
        let first = handle.allocate().unwrap();
        let second = handle.allocate().unwrap();
        assert!(handle.allocate().is_none(), "pending cap");
        let (a, b, c, d) = (peer().await, peer().await, peer().await, peer().await);
        send(&a, relay, &bind_packet(first)).await;
        send(&b, relay, &bind_packet(first)).await;
        assert!(handle.allocate().is_none(), "session cap");
        // The second token cannot pair either while the relay is full.
        send(&c, relay, &bind_packet(second)).await;
        send(&d, relay, &bind_packet(second)).await;
        assert_eq!(
            handle.stats(),
            RelayStats {
                pending: 1,
                paired: 1
            }
        );
    }

    #[tokio::test]
    async fn test_allocator_needs_a_public_address() {
        let relay = Relay::bind(addr("0.0.0.0:0"), RelayLimits::default())
            .await
            .unwrap();
        assert!(relay.handle().public_addr().is_none());
        assert!(RelayAllocator::allocate(&relay.handle()).is_none());
        let public = addr("203.0.113.9:7301");
        let relay = relay.with_public_addr(Some(public));
        let (token, offered) = RelayAllocator::allocate(&relay.handle()).unwrap();
        assert_eq!(offered, public);
        assert_ne!(token, [0; 16]);
        assert_ne!(relay.handle().allocate().unwrap(), token);
    }

    #[test]
    fn test_unpaired_tokens_expire() {
        let now = Instant::now();
        let mut table = Table::new(RelayLimits::default());
        let token = table.allocate(now).unwrap();
        let (a, b) = (addr("127.0.0.1:1000"), addr("127.0.0.1:1001"));
        assert_eq!(table.handle(&bind_packet(token), a, now), Action::Bound);
        let later = now + Duration::from_secs(30);
        assert_eq!(
            table.handle(&bind_packet(token), b, later),
            Action::Drop(DropReason::UnknownToken)
        );
        table.expire(later);
        assert_eq!(table.stats(), RelayStats::default());
        assert!(table.peers.is_empty());
    }

    #[test]
    fn test_idle_sessions_are_freed() {
        let now = Instant::now();
        let mut table = Table::new(RelayLimits::default());
        let token = table.allocate(now).unwrap();
        let (a, b) = (addr("127.0.0.1:1000"), addr("127.0.0.1:1001"));
        table.handle(&bind_packet(token), a, now);
        assert_eq!(table.handle(&bind_packet(token), b, now), Action::Paired);
        // Traffic keeps the session alive past the allocation time.
        let busy = now + Duration::from_secs(25);
        assert_eq!(table.handle(b"x", a, busy), Action::Forward(b));
        let still = busy + Duration::from_secs(29);
        assert_eq!(table.handle(b"y", b, still), Action::Forward(a));
        table.expire(still + Duration::from_secs(30));
        assert_eq!(table.stats(), RelayStats::default());
        assert_eq!(
            table.handle(b"z", a, still + Duration::from_secs(31)),
            Action::Drop(DropReason::Unbound)
        );
    }

    #[test]
    fn test_byte_rate_cap_drops_and_refills() {
        let limits = RelayLimits {
            session_bytes_per_sec: 1000,
            ..RelayLimits::default()
        };
        let now = Instant::now();
        let mut table = Table::new(limits);
        let token = table.allocate(now).unwrap();
        let (a, b) = (addr("127.0.0.1:1000"), addr("127.0.0.1:1001"));
        table.handle(&bind_packet(token), a, now);
        table.handle(&bind_packet(token), b, now);
        let packet = [0_u8; 400];
        assert_eq!(table.handle(&packet, a, now), Action::Forward(b));
        assert_eq!(table.handle(&packet, b, now), Action::Forward(a));
        assert_eq!(
            table.handle(&packet, a, now),
            Action::Drop(DropReason::ByteRate)
        );
        let refilled = now + Duration::from_millis(500);
        assert_eq!(table.handle(&packet, a, refilled), Action::Forward(b));
    }

    #[test]
    fn test_binds_per_ip_are_capped() {
        let limits = RelayLimits {
            binds_per_minute: 3,
            allocation_ttl: Duration::from_secs(120),
            ..RelayLimits::default()
        };
        let now = Instant::now();
        let mut table = Table::new(limits);
        for port in 0..3 {
            let token = table.allocate(now).unwrap();
            assert_eq!(
                table.handle(
                    &bind_packet(token),
                    addr(&format!("192.0.2.1:{}", 2000 + port)),
                    now
                ),
                Action::Bound
            );
        }
        let token = table.allocate(now).unwrap();
        assert_eq!(
            table.handle(&bind_packet(token), addr("192.0.2.1:3000"), now),
            Action::Drop(DropReason::BindRate)
        );
        // Another IP is not affected, and the window resets.
        assert_eq!(
            table.handle(&bind_packet(token), addr("192.0.2.2:3000"), now),
            Action::Bound
        );
        let next = now + BIND_WINDOW;
        assert_eq!(
            table.handle(&bind_packet(token), addr("192.0.2.1:3000"), next),
            Action::Paired
        );
    }

    #[test]
    fn test_forged_binds_with_unknown_tokens_do_not_fill_the_counter() {
        let limits = RelayLimits {
            max_tracked_ips: 4,
            ..RelayLimits::default()
        };
        let now = Instant::now();
        let mut table = Table::new(limits);
        for i in 0..100_u8 {
            let from = SocketAddr::from(([198, 18, 0, i], 4000));
            assert_eq!(
                table.handle(&bind_packet([i; 16]), from, now),
                Action::Drop(DropReason::UnknownToken)
            );
        }
        let token = table.allocate(now).unwrap();
        assert_eq!(
            table.handle(&bind_packet(token), addr("192.0.2.1:3000"), now),
            Action::Bound
        );
    }

    #[test]
    fn test_an_unpaired_side_moves_to_a_new_token() {
        let now = Instant::now();
        let mut table = Table::new(RelayLimits::default());
        let (host, stranger, viewer) = (
            addr("192.0.2.1:4433"),
            addr("192.0.2.2:5000"),
            addr("192.0.2.3:6000"),
        );
        // A viewer that never binds made the host bind `first`.
        let first = table.allocate(now).unwrap();
        let second = table.allocate(now).unwrap();
        assert_eq!(table.handle(&bind_packet(first), host, now), Action::Bound);
        assert_eq!(table.handle(&bind_packet(second), host, now), Action::Bound);
        assert_eq!(
            table.handle(&bind_packet(second), viewer, now),
            Action::Paired
        );
        // The stranger who later binds `first` is paired with no one.
        assert_eq!(
            table.handle(&bind_packet(first), stranger, now),
            Action::Bound
        );
        assert_eq!(table.handle(b"hello", viewer, now), Action::Forward(host));
        assert_eq!(table.handle(b"hello", host, now), Action::Forward(viewer));
        assert_eq!(
            table.handle(b"hello", stranger, now),
            Action::Drop(DropReason::NotPaired)
        );
    }

    #[test]
    fn test_a_paired_side_leaves_only_a_silent_session() {
        let now = Instant::now();
        let mut table = Table::new(RelayLimits::default());
        let (host, viewer) = (addr("192.0.2.1:4433"), addr("192.0.2.3:6000"));
        let first = table.allocate(now).unwrap();
        table.handle(&bind_packet(first), host, now);
        assert_eq!(
            table.handle(&bind_packet(first), viewer, now),
            Action::Paired
        );
        let next = table.allocate(now).unwrap();
        assert_eq!(
            table.handle(&bind_packet(next), host, now),
            Action::Drop(DropReason::AlreadyBound)
        );
        let later = now + REBIND_AFTER_IDLE;
        assert_eq!(table.handle(&bind_packet(next), host, later), Action::Bound);
        assert_eq!(
            table.stats(),
            RelayStats {
                pending: 1,
                paired: 0
            }
        );
        assert_eq!(
            table.handle(b"late", viewer, later),
            Action::Drop(DropReason::Unbound)
        );
    }
}
