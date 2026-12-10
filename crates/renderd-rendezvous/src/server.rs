//! The rendezvous server.
//!
//! It accepts QUIC connections with ALPN `renderd-rendezvous-v1`. A host
//! connection registers a code and stays open; while it is open the server
//! can reach that host. A viewer connection asks for one code, gets the
//! host's addresses (and maybe a relay), and closes. The host learns about
//! the viewer over its open connection at the same moment, so both can
//! punch holes towards each other at once.
//!
//! The server keeps everything in memory and drops a host's code when its
//! connection ends.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use quinn::{Connection, Endpoint, RecvStream, SendStream};
use tokio::sync::mpsc;

use crate::code::HostCode;
use crate::error::RendezvousError;
use crate::protocol::{
    read_frame, write_frame, ClientMessage, ErrorKind, RelayOffer, ServerMessage, MAX_LOCAL_ADDRS,
    PROTOCOL_VERSION,
};
use crate::ratelimit::{IpLimiter, Rate, Refusal};

/// Hands out relay allocations for a viewer and host pair.
///
/// A relay that runs in the same process implements this by calling its own
/// `allocate`. Returning `None` means no relay is offered this time.
pub trait RelayAllocator: Send + Sync {
    /// Allocates a relay session: its 16-byte token and the relay's public
    /// UDP address.
    fn allocate(&self) -> Option<([u8; 16], SocketAddr)>;
}

/// Limits the rendezvous server enforces.
#[derive(Debug, Clone)]
pub struct RendezvousLimits {
    /// Most hosts registered at once; more get [`ErrorKind::ServerFull`].
    pub max_hosts: usize,
    /// New connections allowed per source IP.
    pub connection_rate: Rate,
    /// Requests (register or connect) allowed per source IP.
    pub request_rate: Rate,
    /// Most connections open at once per source IP.
    pub max_connections_per_ip: u32,
    /// Most source IPs tracked at once.
    pub max_tracked_ips: usize,
    /// A connection with no packets for this long is closed. Hosts send
    /// keep-alives well inside it.
    pub idle_timeout: Duration,
    /// A new connection must open its stream and send its request within this.
    pub request_timeout: Duration,
    /// Viewers waiting for one host's notice; more get [`ErrorKind::RateLimited`].
    pub incoming_queue: usize,
}

impl Default for RendezvousLimits {
    fn default() -> Self {
        Self {
            max_hosts: 10_000,
            connection_rate: Rate {
                burst: 20,
                per_minute: 60,
            },
            request_rate: Rate {
                burst: 20,
                per_minute: 60,
            },
            // Many hosts can share one public IP behind carrier-grade NAT.
            max_connections_per_ip: 64,
            max_tracked_ips: 100_000,
            idle_timeout: Duration::from_secs(30),
            request_timeout: Duration::from_secs(10),
            incoming_queue: 8,
        }
    }
}

/// One registered host.
struct HostEntry {
    connection_id: usize,
    reflexive: SocketAddr,
    local_addrs: Vec<SocketAddr>,
    notify: mpsc::Sender<ServerMessage>,
}

struct State {
    limits: RendezvousLimits,
    relay: Option<Arc<dyn RelayAllocator>>,
    hosts: Mutex<HashMap<HostCode, HostEntry>>,
    limiter: Mutex<IpLimiter>,
}

impl State {
    fn hosts(&self) -> std::sync::MutexGuard<'_, HashMap<HostCode, HostEntry>> {
        self.hosts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn limiter(&self) -> std::sync::MutexGuard<'_, IpLimiter> {
        self.limiter.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A rendezvous server bound to a UDP address.
pub struct RendezvousServer {
    endpoint: Endpoint,
    state: Arc<State>,
}

impl RendezvousServer {
    /// Binds the server to `endpoint_addr`.
    ///
    /// `tls` should come from
    /// [`renderd_net::ServerTlsConfig::for_rendezvous`]. Call
    /// [`RendezvousServer::run`] to serve.
    ///
    /// # Errors
    /// [`RendezvousError`] if the TLS configuration is unusable or the socket
    /// cannot be bound.
    pub fn new(
        endpoint_addr: SocketAddr,
        tls: rustls::ServerConfig,
        limits: RendezvousLimits,
        relay_allocator: Option<Arc<dyn RelayAllocator>>,
    ) -> Result<Self, RendezvousError> {
        let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls).map_err(|e| {
            renderd_net::NetError::Tls(format!("unusable rendezvous TLS config: {e}"))
        })?;
        let mut config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
        config.transport_config(Arc::new(transport_config(&limits)));
        let endpoint = Endpoint::server(config, endpoint_addr)?;
        let limiter = IpLimiter::new(
            limits.connection_rate,
            limits.request_rate,
            limits.max_connections_per_ip,
            limits.max_tracked_ips,
        );
        Ok(Self {
            endpoint,
            state: Arc::new(State {
                limits,
                relay: relay_allocator,
                hosts: Mutex::new(HashMap::new()),
                limiter: Mutex::new(limiter),
            }),
        })
    }

    /// The address the server listens on.
    ///
    /// # Errors
    /// The I/O error if the socket address cannot be read.
    pub fn local_addr(&self) -> Result<SocketAddr, RendezvousError> {
        Ok(self.endpoint.local_addr()?)
    }

    /// Number of hosts registered now.
    pub fn host_count(&self) -> usize {
        self.state.hosts().len()
    }

    /// Serves connections until [`RendezvousServer::close`] is called.
    pub async fn run(&self) {
        while let Some(incoming) = self.endpoint.accept().await {
            // The source of a first packet can be forged. Make the peer prove
            // it owns the address with a stateless Retry before it is charged
            // to that address's limits, so a forger can neither use up another
            // IP's allowance nor fill the source table.
            if !incoming.remote_address_validated() {
                if let Err(e) = incoming.retry() {
                    e.into_incoming().ignore();
                }
                continue;
            }
            let ip = incoming.remote_address().ip().to_canonical();
            let admitted = self.state.limiter().open(ip, Instant::now());
            if let Err(refusal) = admitted {
                tracing::debug!(%ip, ?refusal, "rendezvous connection refused");
                incoming.refuse();
                continue;
            }
            let state = Arc::clone(&self.state);
            tokio::spawn(async move {
                match incoming.await {
                    Ok(connection) => serve_connection(&state, connection, ip).await,
                    Err(e) => tracing::debug!(%ip, error = %e, "rendezvous handshake failed"),
                }
                state.limiter().close(ip, Instant::now());
            });
        }
    }

    /// Stops accepting and closes every connection.
    pub fn close(&self) {
        self.endpoint
            .close(quinn::VarInt::from_u32(0), b"shutting down");
    }
}

fn transport_config(limits: &RendezvousLimits) -> quinn::TransportConfig {
    let mut transport = quinn::TransportConfig::default();
    transport.max_concurrent_bidi_streams(1_u32.into());
    transport.max_concurrent_uni_streams(0_u32.into());
    transport.datagram_receive_buffer_size(None);
    transport.max_idle_timeout(limits.idle_timeout.try_into().ok());
    transport.stream_receive_window(quinn::VarInt::from_u32(64 * 1024));
    transport.receive_window(quinn::VarInt::from_u32(128 * 1024));
    transport
}

/// Rewrites an IPv4-mapped IPv6 address to plain IPv4.
const fn canonical(addr: SocketAddr) -> SocketAddr {
    SocketAddr::new(addr.ip().to_canonical(), addr.port())
}

/// Keeps at most [`MAX_LOCAL_ADDRS`] addresses, dropping ones a peer cannot use.
fn sanitize(addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let mut out: Vec<SocketAddr> = Vec::new();
    for addr in addrs {
        let addr = canonical(addr);
        let ip = addr.ip();
        if addr.port() == 0 || ip.is_unspecified() || ip.is_multicast() || out.contains(&addr) {
            continue;
        }
        if let IpAddr::V4(v4) = ip {
            if v4.is_broadcast() {
                continue;
            }
        }
        out.push(addr);
        if out.len() == MAX_LOCAL_ADDRS {
            break;
        }
    }
    out
}

fn refusal_error(refusal: Refusal) -> ServerMessage {
    let message = match refusal {
        Refusal::RequestRate => "too many requests, try again later",
        Refusal::ConnectionRate | Refusal::Concurrent | Refusal::TooManySources => {
            "too many connections, try again later"
        }
    };
    error(ErrorKind::RateLimited, message)
}

fn error(kind: ErrorKind, message: &str) -> ServerMessage {
    ServerMessage::Error {
        kind,
        message: message.to_string(),
    }
}

async fn serve_connection(state: &Arc<State>, connection: Connection, ip: IpAddr) {
    let timeout = state.limits.request_timeout;
    let first = tokio::time::timeout(timeout, async {
        let (send, mut recv) = connection.accept_bi().await.ok()?;
        let message = read_frame::<_, ClientMessage>(&mut recv).await;
        Some((send, recv, message))
    })
    .await;
    let Ok(Some((mut send, recv, message))) = first else {
        connection.close(quinn::VarInt::from_u32(1), b"no request");
        return;
    };
    let Ok(Some(message)) = message else {
        reply_and_close(
            &connection,
            &mut send,
            &error(ErrorKind::BadRequest, "malformed request"),
        )
        .await;
        return;
    };
    let allowed = state.limiter().request(ip, Instant::now());
    if let Err(refusal) = allowed {
        reply_and_close(&connection, &mut send, &refusal_error(refusal)).await;
        return;
    }

    match message {
        ClientMessage::Register {
            version,
            code,
            local_addrs,
        } => {
            serve_host(
                state,
                &connection,
                send,
                recv,
                ip,
                version,
                &code,
                local_addrs,
            )
            .await;
        }
        ClientMessage::Connect {
            version,
            code,
            local_addrs,
        } => {
            let reply = viewer_reply(state, &connection, version, &code, local_addrs);
            reply_and_close(&connection, &mut send, &reply).await;
        }
    }
}

/// Sends one last message, waits for the peer to receive it, then closes.
async fn reply_and_close(connection: &Connection, send: &mut SendStream, message: &ServerMessage) {
    if write_frame(send, message).await.is_ok() && send.finish().is_ok() {
        let _ = tokio::time::timeout(Duration::from_secs(5), send.stopped()).await;
    }
    connection.close(quinn::VarInt::from_u32(0), b"done");
}

fn check_request(version: u16, code: &str) -> Result<HostCode, ServerMessage> {
    if version != PROTOCOL_VERSION {
        return Err(error(
            ErrorKind::BadRequest,
            &format!(
                "unsupported protocol version {version}, this server speaks {PROTOCOL_VERSION}"
            ),
        ));
    }
    HostCode::parse(code).map_err(|e| error(ErrorKind::BadRequest, &e.to_string()))
}

/// Claims `code` for this connection. Re-registering on the same connection
/// updates the entry.
fn claim(
    state: &State,
    code: HostCode,
    connection: &Connection,
    local_addrs: Vec<SocketAddr>,
    notify: &mpsc::Sender<ServerMessage>,
) -> Result<SocketAddr, ServerMessage> {
    let reflexive = canonical(connection.remote_address());
    let mut hosts = state.hosts();
    if let Some(entry) = hosts.get_mut(&code) {
        if entry.connection_id != connection.stable_id() {
            return Err(error(ErrorKind::CodeTaken, "another host holds this code"));
        }
        entry.reflexive = reflexive;
        entry.local_addrs = local_addrs;
        return Ok(reflexive);
    }
    if hosts.len() >= state.limits.max_hosts {
        return Err(error(
            ErrorKind::ServerFull,
            "the server holds too many hosts",
        ));
    }
    hosts.insert(
        code,
        HostEntry {
            connection_id: connection.stable_id(),
            reflexive,
            local_addrs,
            notify: notify.clone(),
        },
    );
    drop(hosts);
    Ok(reflexive)
}

/// Drops every code this connection holds.
fn release(state: &State, connection: &Connection) {
    let id = connection.stable_id();
    state.hosts().retain(|_, entry| entry.connection_id != id);
}

#[allow(clippy::too_many_arguments)]
async fn serve_host(
    state: &Arc<State>,
    connection: &Connection,
    mut send: SendStream,
    mut recv: RecvStream,
    ip: IpAddr,
    version: u16,
    code: &str,
    local_addrs: Vec<SocketAddr>,
) {
    let (notify, mut notices) = mpsc::channel(state.limits.incoming_queue.max(1));
    let mut held: Option<HostCode> = None;
    let mut request = Some((version, code.to_string(), local_addrs));

    loop {
        if let Some((version, code, local_addrs)) = request.take() {
            let claimed = check_request(version, &code).and_then(|code| {
                if held.is_some_and(|h| h != code) {
                    return Err(error(ErrorKind::BadRequest, "one code per connection"));
                }
                claim(state, code, connection, sanitize(local_addrs), &notify).map(|r| (code, r))
            });
            match claimed {
                Ok((code, reflexive_addr)) => {
                    held = Some(code);
                    tracing::debug!(%code, %reflexive_addr, "host registered");
                    let reply = ServerMessage::Registered { reflexive_addr };
                    if write_frame(&mut send, &reply).await.is_err() {
                        break;
                    }
                }
                Err(reply) => {
                    if held.is_none() {
                        reply_and_close(connection, &mut send, &reply).await;
                        return;
                    }
                    if write_frame(&mut send, &reply).await.is_err() {
                        break;
                    }
                }
            }
        }

        tokio::select! {
            notice = notices.recv() => {
                let Some(notice) = notice else { break };
                if write_frame(&mut send, &notice).await.is_err() {
                    break;
                }
            }
            frame = read_frame::<_, ClientMessage>(&mut recv) => {
                match frame {
                    Ok(Some(ClientMessage::Register { version, code, local_addrs })) => {
                        let allowed = state.limiter().request(ip, Instant::now());
                        if let Err(refusal) = allowed {
                            if write_frame(&mut send, &refusal_error(refusal)).await.is_err() {
                                break;
                            }
                            continue;
                        }
                        request = Some((version, code, local_addrs));
                    }
                    Ok(Some(ClientMessage::Connect { .. })) => {
                        let reply = error(ErrorKind::BadRequest, "a host connection cannot connect");
                        if write_frame(&mut send, &reply).await.is_err() {
                            break;
                        }
                    }
                    Ok(None) | Err(_) => break,
                }
            }
            _ = connection.closed() => break,
        }
    }

    release(state, connection);
    if let Some(code) = held {
        tracing::debug!(%code, "host registration ended");
    }
    connection.close(quinn::VarInt::from_u32(0), b"registration ended");
}

fn viewer_reply(
    state: &State,
    connection: &Connection,
    version: u16,
    code: &str,
    local_addrs: Vec<SocketAddr>,
) -> ServerMessage {
    let code = match check_request(version, code) {
        Ok(code) => code,
        Err(reply) => return reply,
    };
    let found = state.hosts().get(&code).map(|entry| {
        (
            entry.reflexive,
            entry.local_addrs.clone(),
            entry.notify.clone(),
        )
    });
    let Some((host_reflexive, host_local_addrs, notify)) = found else {
        return error(ErrorKind::NotFound, "no host is online with this code");
    };
    let relay = state
        .relay
        .as_ref()
        .and_then(|relay| relay.allocate())
        .map(|(token, addr)| RelayOffer::new(addr, token));
    let incoming = ServerMessage::Incoming {
        viewer_reflexive: canonical(connection.remote_address()),
        viewer_local_addrs: sanitize(local_addrs),
        relay: relay.clone(),
    };
    if notify.try_send(incoming).is_err() {
        return error(ErrorKind::RateLimited, "the host is busy, try again later");
    }
    tracing::debug!(%code, "viewer sent to host");
    ServerMessage::Peer {
        host_reflexive,
        host_local_addrs,
        relay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_drops_useless_and_extra_addresses() {
        let addrs: Vec<SocketAddr> = [
            "0.0.0.0:9000",
            "192.168.1.2:0",
            "255.255.255.255:9000",
            "224.0.0.1:9000",
            "[::ffff:192.168.1.2]:9000",
            "192.168.1.2:9000",
        ]
        .iter()
        .map(|s| s.parse().unwrap())
        .chain((1..=20).map(|i| SocketAddr::from(([10, 0, 0, i], 9000))))
        .collect();
        let clean = sanitize(addrs);
        assert_eq!(clean.len(), MAX_LOCAL_ADDRS);
        assert_eq!(clean[0], "192.168.1.2:9000".parse().unwrap());
        assert_eq!(clean[1], "10.0.0.1:9000".parse().unwrap());
    }

    #[test]
    fn test_check_request_rejects_bad_version_and_code() {
        assert!(check_request(PROTOCOL_VERSION, "ABCD-EFGH").is_ok());
        assert!(matches!(
            check_request(PROTOCOL_VERSION + 1, "ABCD-EFGH"),
            Err(ServerMessage::Error {
                kind: ErrorKind::BadRequest,
                ..
            })
        ));
        assert!(matches!(
            check_request(PROTOCOL_VERSION, "nope"),
            Err(ServerMessage::Error {
                kind: ErrorKind::BadRequest,
                ..
            })
        ));
    }
}
