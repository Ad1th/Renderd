//! QUIC client wrapper for initiating Renderd peer connections.

use quinn::{Endpoint, EndpointConfig};
use rustls::ClientConfig;
use std::net::SocketAddr;
use std::sync::Arc;

use std::time::Duration;

use crate::error::NetError;
use crate::raw::RawSender;
use crate::tap::StunWatch;
use crate::transport::{bind_udp, bind_udp_dual, tapped, transport_config};

/// Wrapper around a [`quinn::Endpoint`] operating as a client.
pub struct QuicClient {
    endpoint: Endpoint,
    raw: RawSender,
    stun: StunWatch,
}

impl QuicClient {
    /// Binds a client endpoint to an ephemeral UDP port on every address:
    /// dual-stack IPv6 where the computer has IPv6, IPv4 (`0.0.0.0:0`)
    /// otherwise.
    ///
    /// # Errors
    /// Returns [`NetError`] if socket binding fails.
    pub fn bind_ephemeral() -> Result<Self, NetError> {
        let socket = bind_udp_dual(SocketAddr::from(([0, 0, 0, 0], 0)))
            .map_err(|e| NetError::Connection(format!("Failed to bind client socket: {e}")))?;
        Self::from_socket(socket)
    }

    /// Like [`Self::bind_ephemeral`], but on `port` when nothing else uses it.
    ///
    /// # Errors
    /// Returns [`NetError`] if socket binding fails.
    pub fn bind_preferring(port: u16) -> Result<Self, NetError> {
        match bind_udp_dual(SocketAddr::from(([0, 0, 0, 0], port))) {
            Ok(socket) => Self::from_socket(socket),
            Err(e) => {
                tracing::debug!(port, error = %e, "port is taken; using any other");
                Self::bind_ephemeral()
            }
        }
    }

    /// Binds a client endpoint to an ephemeral port on 127.0.0.1, for tests.
    ///
    /// # Errors
    /// Returns [`NetError`] if socket binding fails.
    pub fn bind_local_v4() -> Result<Self, NetError> {
        let socket = bind_udp(SocketAddr::from(([127, 0, 0, 1], 0)))
            .map_err(|e| NetError::Connection(format!("Failed to bind client socket: {e}")))?;
        Self::from_socket(socket)
    }

    fn from_socket(socket: std::net::UdpSocket) -> Result<Self, NetError> {
        let raw = RawSender::new(&socket)
            .map_err(|e| NetError::Connection(format!("Failed to clone client socket: {e}")))?;
        let stun = StunWatch::default();
        let (socket, runtime) = tapped(socket, &stun)
            .map_err(|e| NetError::Connection(format!("Failed to set up client socket: {e}")))?;
        let endpoint =
            Endpoint::new_with_abstract_socket(EndpointConfig::default(), None, socket, runtime)
                .map_err(|e| {
                    NetError::Connection(format!("Failed to bind client endpoint: {e}"))
                })?;

        Ok(Self {
            endpoint,
            raw,
            stun,
        })
    }

    /// Asks the STUN `servers` which public address this endpoint's packets
    /// come from. See [`StunWatch::ask`].
    pub async fn public_addrs(&self, servers: &[SocketAddr], wait: Duration) -> Vec<SocketAddr> {
        self.stun.ask(&self.raw, servers, wait).await
    }

    /// Initiates a QUIC connection to a remote server address using the specified TLS
    /// configuration and server name, starting at the 1200-byte minimum MTU.
    ///
    /// # Errors
    /// Returns [`NetError`] if connection initiation or TLS handshake fails.
    pub async fn connect(
        &self,
        addr: SocketAddr,
        server_name: &str,
        tls_config: ClientConfig,
    ) -> Result<quinn::Connection, NetError> {
        self.connect_with_mtu(addr, server_name, tls_config, 1200)
            .await
    }

    /// Initiates a QUIC connection, starting path MTU at `initial_mtu` bytes.
    ///
    /// # Errors
    /// Returns [`NetError`] if connection initiation or TLS handshake fails.
    pub async fn connect_with_mtu(
        &self,
        addr: SocketAddr,
        server_name: &str,
        tls_config: ClientConfig,
        initial_mtu: u16,
    ) -> Result<quinn::Connection, NetError> {
        let crypto =
            quinn::crypto::rustls::QuicClientConfig::try_from(tls_config).map_err(|e| {
                NetError::Tls(format!("Failed to convert TLS client config for QUIC: {e}"))
            })?;
        let mut client_config = quinn::ClientConfig::new(Arc::new(crypto));
        client_config.transport_config(Arc::new(transport_config(initial_mtu)));

        let connecting = self
            .endpoint
            .connect_with(client_config, addr, server_name)
            .map_err(|e| {
                NetError::Connection(format!("Failed to initiate QUIC connection to {addr}: {e}"))
            })?;

        let connection = connecting.await.map_err(|e| {
            NetError::Connection(format!("QUIC client handshake failed with {addr}: {e}"))
        })?;

        Ok(connection)
    }

    /// Returns the local socket address this client endpoint is bound to.
    ///
    /// # Errors
    /// Returns [`NetError`] if retrieving the local socket address fails.
    pub fn local_addr(&self) -> Result<SocketAddr, NetError> {
        self.endpoint.local_addr().map_err(NetError::Io)
    }

    /// Sends hole-punch packets from this endpoint's UDP port to each target.
    ///
    /// See [`RawSender::punch`]; this takes about two seconds.
    pub async fn punch(&self, targets: &[SocketAddr]) {
        self.raw.punch(targets).await;
    }

    /// Sends hole-punch packets that open this side's NAT and never arrive.
    ///
    /// See [`RawSender::punch_faintly`]; this takes about two seconds.
    pub async fn punch_faintly(&self, targets: &[SocketAddr]) {
        self.raw.punch_faintly(targets).await;
    }

    /// Whether a hole-punch packet of the other computer has arrived here.
    #[must_use]
    pub fn heard_punch(&self) -> bool {
        self.stun.heard_punch()
    }

    /// Waits until a hole-punch packet of the other computer arrives here.
    pub async fn punched(&self) {
        self.stun.punched().await;
    }

    /// Sends one raw datagram from this endpoint's UDP port, for example a
    /// relay bind packet.
    ///
    /// # Errors
    /// Returns [`NetError::Io`] if the send fails.
    pub async fn send_raw(&self, addr: SocketAddr, bytes: &[u8]) -> Result<(), NetError> {
        self.raw.send_raw(addr, bytes).await.map_err(NetError::Io)
    }

    /// Closes the client endpoint with an error code and reason message.
    pub fn close(&self, error_code: u32, reason: &[u8]) {
        self.endpoint
            .close(quinn::VarInt::from_u32(error_code), reason);
    }
}
