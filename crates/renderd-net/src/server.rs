//! QUIC server wrapper for listening for incoming Renderd peer connections.

use quinn::{Endpoint, EndpointConfig};
use rustls::{ClientConfig, ServerConfig};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::task::JoinSet;

use crate::error::NetError;
use crate::raw::RawSender;
use crate::tap::StunWatch;
use crate::transport::{bind_udp_dual, tapped, transport_config, RENDEZVOUS_KEEP_ALIVE};

/// Handshakes that may run at once. More clients wait their turn in quinn.
const MAX_HANDSHAKES: usize = 32;

type Handshakes = JoinSet<Result<quinn::Connection, quinn::ConnectionError>>;

/// Wrapper around a [`quinn::Endpoint`] operating as a server.
pub struct QuicServer {
    endpoint: Endpoint,
    raw: RawSender,
    stun: StunWatch,
    /// Clients that have knocked and are not in yet.
    handshakes: Mutex<Handshakes>,
}

impl QuicServer {
    /// Binds a QUIC server endpoint to the specified address with the given TLS configuration.
    ///
    /// Uses the 1200-byte QUIC minimum as the initial MTU; prefer
    /// [`QuicServer::bind_with_mtu`] when the configured MTU is known.
    ///
    /// # Errors
    /// Returns [`NetError`] if the socket binding or TLS configuration fails.
    pub fn bind(addr: SocketAddr, tls_config: ServerConfig) -> Result<Self, NetError> {
        Self::bind_with_mtu(addr, tls_config, 1200)
    }

    /// Binds a QUIC server endpoint, starting path MTU at `initial_mtu` bytes.
    ///
    /// # Errors
    /// Returns [`NetError`] if the socket binding or TLS configuration fails.
    pub fn bind_with_mtu(
        addr: SocketAddr,
        tls_config: ServerConfig,
        initial_mtu: u16,
    ) -> Result<Self, NetError> {
        let crypto =
            quinn::crypto::rustls::QuicServerConfig::try_from(tls_config).map_err(|e| {
                NetError::Tls(format!("Failed to convert TLS server config for QUIC: {e}"))
            })?;
        let mut server_config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
        server_config.transport_config(Arc::new(transport_config(initial_mtu)));

        // 0.0.0.0 becomes a dual-stack [::] socket, so viewers can also
        // come in over IPv6.
        let socket = bind_udp_dual(addr).map_err(|e| {
            NetError::Connection(format!("Failed to bind UDP socket on {addr}: {e}"))
        })?;
        let raw = RawSender::new(&socket).map_err(|e| {
            NetError::Connection(format!("Failed to clone UDP socket on {addr}: {e}"))
        })?;
        let stun = StunWatch::default();
        let (socket, runtime) = tapped(socket, &stun).map_err(|e| {
            NetError::Connection(format!("Failed to set up UDP socket on {addr}: {e}"))
        })?;

        let endpoint = Endpoint::new_with_abstract_socket(
            EndpointConfig::default(),
            Some(server_config),
            socket,
            runtime,
        )
        .map_err(|e| {
            NetError::Connection(format!(
                "Failed to bind QUIC server endpoint on {addr}: {e}"
            ))
        })?;

        Ok(Self {
            endpoint,
            raw,
            stun,
            handshakes: Mutex::new(JoinSet::new()),
        })
    }

    /// Asks the STUN `servers` which public address this endpoint's packets
    /// come from. See [`StunWatch::ask`].
    pub async fn public_addrs(&self, servers: &[SocketAddr], wait: Duration) -> Vec<SocketAddr> {
        self.stun.ask(&self.raw, servers, wait).await
    }

    /// Returns the local socket address this server endpoint is bound to.
    ///
    /// # Errors
    /// Returns [`NetError`] if retrieving the local socket address fails.
    pub fn local_addr(&self) -> Result<SocketAddr, NetError> {
        self.endpoint.local_addr().map_err(NetError::Io)
    }

    /// Waits for the next peer that completes its handshake.
    ///
    /// Handshakes run side by side, so a peer that gave up halfway does not
    /// hold up the next one, and one that fails is only logged.
    ///
    /// # Errors
    /// Returns [`NetError`] when the server endpoint is closed.
    // The lock is held while waiting: there is one accept loop.
    #[allow(clippy::significant_drop_tightening)]
    pub async fn accept(&self) -> Result<quinn::Connection, NetError> {
        let mut handshakes = self.handshakes.lock().await;
        loop {
            tokio::select! {
                incoming = self.endpoint.accept(), if handshakes.len() < MAX_HANDSHAKES => {
                    let incoming = incoming.ok_or_else(|| {
                        NetError::Connection("QUIC server endpoint closed".to_string())
                    })?;
                    handshakes.spawn(async move { incoming.await });
                }
                Some(finished) = handshakes.join_next() => match finished {
                    Ok(Ok(connection)) => return Ok(connection),
                    Ok(Err(e)) => tracing::warn!("QUIC connection handshake failed: {e}"),
                    Err(e) => tracing::error!("QUIC connection handshake task failed: {e}"),
                },
            }
        }
    }

    /// Connects out to `addr` from this server's own UDP port, as a client.
    ///
    /// The host uses this to reach the rendezvous server, so the address the
    /// rendezvous server sees is the address viewers must reach.
    ///
    /// # Errors
    /// Returns [`NetError`] if the TLS configuration is unusable or the
    /// handshake fails.
    pub async fn connect(
        &self,
        addr: SocketAddr,
        server_name: &str,
        tls_config: ClientConfig,
    ) -> Result<quinn::Connection, NetError> {
        let crypto =
            quinn::crypto::rustls::QuicClientConfig::try_from(tls_config).map_err(|e| {
                NetError::Tls(format!("Failed to convert TLS client config for QUIC: {e}"))
            })?;
        let mut client_config = quinn::ClientConfig::new(Arc::new(crypto));
        let mut transport = transport_config(1200);
        transport.keep_alive_interval(Some(RENDEZVOUS_KEEP_ALIVE));
        client_config.transport_config(Arc::new(transport));
        let connecting = self
            .endpoint
            .connect_with(client_config, addr, server_name)
            .map_err(|e| {
                NetError::Connection(format!("Failed to initiate QUIC connection to {addr}: {e}"))
            })?;
        connecting.await.map_err(|e| {
            NetError::Connection(format!("QUIC client handshake failed with {addr}: {e}"))
        })
    }

    /// Sends hole-punch packets from this endpoint's UDP port to each target.
    ///
    /// See [`RawSender::punch`]; this takes about two seconds.
    pub async fn punch(&self, targets: &[SocketAddr]) {
        self.raw.punch(targets).await;
    }

    /// Sends one raw datagram from this endpoint's UDP port, for example a
    /// relay bind packet.
    ///
    /// # Errors
    /// Returns [`NetError::Io`] if the send fails.
    pub async fn send_raw(&self, addr: SocketAddr, bytes: &[u8]) -> Result<(), NetError> {
        self.raw.send_raw(addr, bytes).await.map_err(NetError::Io)
    }

    /// Closes the server endpoint with an error code and reason message.
    pub fn close(&self, error_code: u32, reason: &[u8]) {
        self.endpoint
            .close(quinn::VarInt::from_u32(error_code), reason);
    }
}
