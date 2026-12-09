//! Reaching a host on another network by its code.
//!
//! The viewer asks the rendezvous server where the host is, from the same
//! UDP port it then uses for the session, and opens the session by the first
//! path that works: the host's LAN address, its public address, or the relay.

use renderd_net::{ClientTlsConfig, QuicClient};
use renderd_rendezvous::{
    dial_host, lan_addrs, DialOptions, HostCode, PathKind, RendezvousTarget, ViewerRendezvous,
};

use crate::error::ViewerError;

/// TLS server name the viewer sends to a host.
const HOST_SERVER_NAME: &str = "renderd-host";

/// How to reach a host through a rendezvous server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRoute {
    /// The rendezvous server, as `host:port`.
    pub server: String,
    /// SHA-256 of the server certificate, as hex.
    pub pin_sha256: Option<String>,
    /// The code the host shows.
    pub code: HostCode,
    /// Whether the relay may be used when no direct path works.
    pub relay_allowed: bool,
}

/// A session connection opened through the rendezvous server.
pub struct RemoteSession {
    /// The endpoint the connection runs on; keep it as long as the
    /// connection.
    pub client: QuicClient,
    /// The QUIC connection to the host.
    pub connection: quinn::Connection,
    /// Which path won.
    pub path: PathKind,
}

/// Finds the host `route` names and opens a session connection to it.
///
/// # Errors
/// [`ViewerError::Network`] if the server cannot be reached, does not know
/// the code, or no path to the host completes a handshake.
pub async fn connect(route: &RemoteRoute, initial_mtu: u16) -> Result<RemoteSession, ViewerError> {
    let net = |e: &dyn std::fmt::Display| ViewerError::Network(e.to_string());

    let mut target = RendezvousTarget::resolve(&route.server)
        .await
        .map_err(|e| net(&e))?;
    if let Some(pin) = &route.pin_sha256 {
        target = target.with_pin(pin.clone());
    }

    // One endpoint for everything: the host punches towards the port the
    // rendezvous server saw, and the relay binds it.
    let client = QuicClient::bind_ephemeral().map_err(|e| net(&e))?;
    let local = client
        .local_addr()
        .map(|addr| lan_addrs(addr.port()))
        .unwrap_or_default();
    let peer = ViewerRendezvous::connect(&client, &target, &route.code, local)
        .await
        .map_err(|e| net(&e))?;
    tracing::info!(
        code = %route.code,
        host_public = %peer.host_reflexive,
        host_lan = ?peer.host_local_addrs,
        relay_offered = peer.relay.is_some(),
        "The rendezvous server found the host"
    );

    let tls = ClientTlsConfig::with_insecure_skip_verify().map_err(|e| net(&e))?;
    let mut options = DialOptions::new(tls, HOST_SERVER_NAME, initial_mtu);
    options.relay_allowed = route.relay_allowed;
    let (connection, path) = dial_host(&client, &peer, &options)
        .await
        .map_err(|e| net(&e))?;
    Ok(RemoteSession {
        client,
        connection,
        path,
    })
}
