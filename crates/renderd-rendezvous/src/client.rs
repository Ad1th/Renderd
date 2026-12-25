//! Host and viewer sides of the rendezvous protocol.
//!
//! The host side, [`HostRegistration`], runs from the host's own
//! [`QuicServer`] endpoint, so the address the rendezvous server sees is the
//! address a viewer must reach. The viewer side, [`ViewerRendezvous`], runs
//! from the [`QuicClient`] the viewer will then use for the session, for the
//! same reason.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

use renderd_net::{ClientTlsConfig, QuicClient, QuicServer};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::code::HostCode;
use crate::error::RendezvousError;
use crate::protocol::{
    read_frame, write_frame, ClientMessage, ErrorKind, RelayOffer, ServerMessage, MAX_LOCAL_ADDRS,
    PROTOCOL_VERSION,
};

/// Time allowed to connect to the rendezvous server and get an answer.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// First wait before a lost host registration is retried.
pub const MIN_BACKOFF: Duration = Duration::from_secs(1);

/// Longest wait between two tries of a host registration.
pub const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// Where the rendezvous server is and how to check it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RendezvousTarget {
    /// UDP address of the server.
    pub addr: SocketAddr,
    /// Name sent as TLS SNI.
    pub server_name: String,
    /// SHA-256 of the server certificate's DER, as hex; `None` accepts any
    /// certificate.
    pub cert_pin_sha256: Option<String>,
}

impl RendezvousTarget {
    /// A target with no certificate pin.
    #[must_use]
    pub fn new(addr: SocketAddr, server_name: impl Into<String>) -> Self {
        Self {
            addr,
            server_name: server_name.into(),
            cert_pin_sha256: None,
        }
    }

    /// Pins the server certificate to `sha256_hex`.
    #[must_use]
    pub fn with_pin(mut self, sha256_hex: impl Into<String>) -> Self {
        self.cert_pin_sha256 = Some(sha256_hex.into());
        self
    }

    /// Resolves `host:port` (for example `relay.example.com:4433`), preferring an
    /// IPv4 address. The host part becomes the TLS server name.
    ///
    /// # Errors
    /// The I/O error if the name does not resolve.
    pub async fn resolve(host_port: &str) -> Result<Self, RendezvousError> {
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host(host_port).await?.collect();
        let addr = addrs
            .iter()
            .find(|a| a.is_ipv4())
            .or_else(|| addrs.first())
            .copied()
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::NotFound, "name has no address")
            })?;
        let host = host_port
            .rsplit_once(':')
            .map_or(host_port, |(host, _)| host)
            .trim_start_matches('[')
            .trim_end_matches(']');
        Ok(Self::new(addr, host))
    }

    fn tls(&self) -> Result<rustls::ClientConfig, RendezvousError> {
        Ok(ClientTlsConfig::for_rendezvous(
            self.cert_pin_sha256.as_deref(),
        )?)
    }
}

/// Where a host is, as the rendezvous server told a viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerInfo {
    /// The host's public address as the server saw it.
    pub host_reflexive: SocketAddr,
    /// The host's own local addresses.
    pub host_local_addrs: Vec<SocketAddr>,
    /// A relay to fall back to.
    pub relay: Option<RelayOffer>,
}

impl PeerInfo {
    /// Every address to try for the host, public address first, no repeats.
    #[must_use]
    pub fn candidates(&self) -> Vec<SocketAddr> {
        candidates(self.host_reflexive, &self.host_local_addrs)
    }
}

/// A viewer that wants to connect, as the rendezvous server told the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingViewer {
    /// The viewer's public address as the server saw it.
    pub viewer_reflexive: SocketAddr,
    /// The viewer's own local addresses.
    pub viewer_local_addrs: Vec<SocketAddr>,
    /// A relay to fall back to; the viewer got the same offer.
    pub relay: Option<RelayOffer>,
}

impl IncomingViewer {
    /// Every address to punch towards, public address first, no repeats.
    #[must_use]
    pub fn candidates(&self) -> Vec<SocketAddr> {
        candidates(self.viewer_reflexive, &self.viewer_local_addrs)
    }
}

/// The reflexive address and at most [`MAX_LOCAL_ADDRS`] local ones. The
/// server is not trusted to have trimmed the list, and every address costs
/// packets.
fn candidates(reflexive: SocketAddr, local: &[SocketAddr]) -> Vec<SocketAddr> {
    let mut out = vec![reflexive];
    for &addr in local.iter().take(MAX_LOCAL_ADDRS) {
        if !out.contains(&addr) {
            out.push(addr);
        }
    }
    out
}

/// Best guess at this machine's LAN addresses, with `port`.
///
/// It asks the OS which local address would route to a public address; no
/// packet is sent. Returns up to one IPv4 and one IPv6 address.
#[must_use]
pub fn lan_addrs(port: u16) -> Vec<SocketAddr> {
    let probes = [
        (
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
            SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1), 9)),
        ),
        (
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
            SocketAddr::from((Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1), 9)),
        ),
    ];
    probes
        .iter()
        .filter_map(|&(bind, probe)| {
            let socket = UdpSocket::bind(bind).ok()?;
            socket.connect(probe).ok()?;
            let ip = socket.local_addr().ok()?.ip();
            let usable = !ip.is_loopback()
                && !ip.is_unspecified()
                && !matches!(ip, IpAddr::V6(v6) if v6.segments()[0] & 0xffc0 == 0xfe80);
            usable.then_some(SocketAddr::new(ip, port))
        })
        .collect()
}

/// What a [`HostRegistration`] reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistrationEvent {
    /// The code is registered; viewers can find the host now.
    Registered {
        /// The host's public address as the server sees it.
        reflexive_addr: SocketAddr,
    },
    /// A viewer wants to connect: punch towards it.
    Incoming(IncomingViewer),
    /// The server refused the registration; it is retried after a wait.
    Refused {
        /// Why it was refused.
        kind: ErrorKind,
        /// Detail from the server.
        message: String,
    },
    /// The connection to the server failed or ended; it is retried after a wait.
    Lost {
        /// What went wrong.
        reason: String,
    },
}

/// Keeps a host registered with a rendezvous server and reports viewers.
///
/// It runs as a background task until dropped, reconnecting with backoff
/// whenever the connection is lost.
pub struct HostRegistration {
    events: mpsc::Receiver<RegistrationEvent>,
    task: JoinHandle<()>,
}

impl HostRegistration {
    /// Starts registering `code` from `server`'s UDP port.
    ///
    /// If `local_addrs` is empty, [`lan_addrs`] is used, read again on each
    /// try so a changed LAN address is picked up.
    ///
    /// Must be called inside a Tokio runtime.
    #[must_use]
    pub fn start(
        server: Arc<QuicServer>,
        target: RendezvousTarget,
        code: HostCode,
        local_addrs: Vec<SocketAddr>,
    ) -> Self {
        let (tx, events) = mpsc::channel(32);
        let task = tokio::spawn(register_forever(server, target, code, local_addrs, tx));
        Self { events, task }
    }

    /// The next event, or `None` once the background task has ended.
    pub async fn next(&mut self) -> Option<RegistrationEvent> {
        self.events.recv().await
    }
}

impl Drop for HostRegistration {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// How one registration attempt ended.
enum AttemptEnd {
    /// Nobody listens for events any more.
    Abandoned,
    /// The attempt failed; `registered` says whether it got as far as
    /// registering.
    Failed {
        registered: bool,
        event: RegistrationEvent,
    },
}

async fn register_forever(
    server: Arc<QuicServer>,
    target: RendezvousTarget,
    code: HostCode,
    local_addrs: Vec<SocketAddr>,
    tx: mpsc::Sender<RegistrationEvent>,
) {
    let mut backoff = MIN_BACKOFF;
    loop {
        let addrs = if local_addrs.is_empty() {
            server
                .local_addr()
                .map(|a| lan_addrs(a.port()))
                .unwrap_or_default()
        } else {
            local_addrs.clone()
        };
        match register_once(&server, &target, code, addrs, &tx).await {
            AttemptEnd::Abandoned => return,
            AttemptEnd::Failed { registered, event } => {
                tracing::info!(?event, "rendezvous registration ended, retrying");
                if registered {
                    backoff = MIN_BACKOFF;
                }
                if tx.send(event).await.is_err() {
                    return;
                }
            }
        }
        tokio::time::sleep(jitter(backoff)).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

/// `base` plus up to a quarter more, so many hosts do not retry in step.
fn jitter(base: Duration) -> Duration {
    let mut byte = [0_u8; 1];
    let _ = getrandom::fill(&mut byte);
    base + base / 4 * u32::from(byte[0]) / 255
}

fn lost(registered: bool, error: &RendezvousError) -> AttemptEnd {
    AttemptEnd::Failed {
        registered,
        event: RegistrationEvent::Lost {
            reason: error.to_string(),
        },
    }
}

async fn register_once(
    server: &QuicServer,
    target: &RendezvousTarget,
    code: HostCode,
    local_addrs: Vec<SocketAddr>,
    tx: &mpsc::Sender<RegistrationEvent>,
) -> AttemptEnd {
    let setup = tokio::time::timeout(REQUEST_TIMEOUT, async {
        let tls = target.tls()?;
        let connection = server
            .connect(target.addr, &target.server_name, tls)
            .await?;
        let (mut send, mut recv) = connection
            .open_bi()
            .await
            .map_err(|e| renderd_net::NetError::Connection(e.to_string()))?;
        let register = ClientMessage::Register {
            version: PROTOCOL_VERSION,
            code: code.to_string(),
            local_addrs,
        };
        write_frame(&mut send, &register).await?;
        let reply = read_frame::<_, ServerMessage>(&mut recv).await?;
        Ok::<_, RendezvousError>((connection, send, recv, reply))
    })
    .await;
    let (connection, _send, mut recv, reply) = match setup {
        Err(_) => return lost(false, &RendezvousError::Timeout),
        Ok(Err(e)) => return lost(false, &e),
        Ok(Ok(parts)) => parts,
    };

    match reply {
        Some(ServerMessage::Registered { reflexive_addr }) => {
            if tx
                .send(RegistrationEvent::Registered { reflexive_addr })
                .await
                .is_err()
            {
                return AttemptEnd::Abandoned;
            }
        }
        Some(ServerMessage::Error { kind, message }) => {
            return AttemptEnd::Failed {
                registered: false,
                event: RegistrationEvent::Refused { kind, message },
            };
        }
        Some(other) => {
            return lost(false, &RendezvousError::Unexpected(format!("{other:?}")));
        }
        None => return lost(false, &RendezvousError::Closed),
    }

    // `_send` stays open: closing it would end the registration.
    let end = loop {
        match read_frame::<_, ServerMessage>(&mut recv).await {
            Ok(Some(ServerMessage::Incoming {
                viewer_reflexive,
                viewer_local_addrs,
                relay,
            })) => {
                let event = RegistrationEvent::Incoming(IncomingViewer {
                    viewer_reflexive,
                    viewer_local_addrs,
                    relay,
                });
                if tx.send(event).await.is_err() {
                    break AttemptEnd::Abandoned;
                }
            }
            Ok(Some(ServerMessage::Error { kind, message })) => {
                tracing::warn!(?kind, %message, "rendezvous server error");
            }
            Ok(Some(other)) => {
                tracing::debug!(message = ?other, "unexpected rendezvous message ignored");
            }
            Ok(None) => break lost(true, &RendezvousError::Closed),
            Err(e) => break lost(true, &e),
        }
    };
    connection.close(quinn::VarInt::from_u32(0), b"bye");
    end
}

/// The viewer side of the rendezvous protocol.
pub struct ViewerRendezvous;

impl ViewerRendezvous {
    /// Asks the rendezvous server where the host with `code` is.
    ///
    /// Uses `client`'s UDP port, so the host learns (and punches towards) the
    /// port the session will come from. The host is told about this viewer
    /// at the same moment this returns; punch and connect right away.
    ///
    /// # Errors
    /// [`RendezvousError::Refused`] if the server refused (for example
    /// [`ErrorKind::NotFound`] when the host is offline),
    /// [`RendezvousError::Timeout`] if it did not answer in
    /// [`REQUEST_TIMEOUT`], or a transport error.
    pub async fn connect(
        client: &QuicClient,
        target: &RendezvousTarget,
        code: &HostCode,
        local_addrs: Vec<SocketAddr>,
    ) -> Result<PeerInfo, RendezvousError> {
        let tls = target.tls()?;
        let attempt = tokio::time::timeout(REQUEST_TIMEOUT, async {
            let connection = client
                .connect(target.addr, &target.server_name, tls)
                .await?;
            let result = async {
                let (mut send, mut recv) = connection
                    .open_bi()
                    .await
                    .map_err(|e| renderd_net::NetError::Connection(e.to_string()))?;
                let request = ClientMessage::Connect {
                    version: PROTOCOL_VERSION,
                    code: code.to_string(),
                    local_addrs,
                };
                write_frame(&mut send, &request).await?;
                let _ = send.finish();
                read_frame::<_, ServerMessage>(&mut recv).await
            }
            .await;
            connection.close(quinn::VarInt::from_u32(0), b"done");
            result
        })
        .await
        .map_err(|_| RendezvousError::Timeout)??;

        match attempt {
            Some(ServerMessage::Peer {
                host_reflexive,
                host_local_addrs,
                relay,
            }) => Ok(PeerInfo {
                host_reflexive,
                host_local_addrs,
                relay,
            }),
            Some(ServerMessage::Error { kind, message }) => {
                Err(RendezvousError::Refused { kind, message })
            }
            Some(other) => Err(RendezvousError::Unexpected(format!("{other:?}"))),
            None => Err(RendezvousError::Closed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_candidates_put_the_public_address_first_without_repeats() {
        let peer = PeerInfo {
            host_reflexive: "203.0.113.5:9000".parse().unwrap(),
            host_local_addrs: vec![
                "192.168.1.5:9000".parse().unwrap(),
                "203.0.113.5:9000".parse().unwrap(),
            ],
            relay: None,
        };
        assert_eq!(
            peer.candidates(),
            vec![
                "203.0.113.5:9000".parse::<SocketAddr>().unwrap(),
                "192.168.1.5:9000".parse().unwrap()
            ]
        );
    }

    #[test]
    fn test_candidates_are_bounded() {
        let viewer = IncomingViewer {
            viewer_reflexive: "203.0.113.5:9000".parse().unwrap(),
            viewer_local_addrs: (0..=255_u8)
                .map(|i| SocketAddr::from(([10, 0, 0, i], 9000)))
                .collect(),
            relay: None,
        };
        assert_eq!(viewer.candidates().len(), 1 + MAX_LOCAL_ADDRS);
    }

    #[test]
    fn test_lan_addrs_are_usable() {
        for addr in lan_addrs(9000) {
            assert_eq!(addr.port(), 9000);
            assert!(!addr.ip().is_loopback());
            assert!(!addr.ip().is_unspecified());
        }
    }

    #[test]
    fn test_jitter_stays_within_a_quarter() {
        for _ in 0..32 {
            let d = jitter(Duration::from_secs(4));
            assert!(d >= Duration::from_secs(4) && d <= Duration::from_secs(5));
        }
    }
}
