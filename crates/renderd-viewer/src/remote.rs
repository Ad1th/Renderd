//! Reaching a host on another network by its code.
//!
//! With a rendezvous server, the viewer asks the server where the host is,
//! from the same UDP port it then uses for the session, and opens the
//! session by the first path that works: the host's LAN address, its public
//! address, or the relay.
//!
//! With a connection code there is no server: the code already lists the
//! host's addresses. The viewer learns its own public address from a free
//! public STUN server, prints a reply code for the host, and dials every
//! address in the code again and again until one path opens.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use renderd_net::{ClientTlsConfig, QuicClient};
use renderd_rendezvous::invite::{candidates, is_nearby};
use renderd_rendezvous::{
    dial_direct, dial_host, lan_addrs, DialOptions, HostCode, Invite, InviteKind, PathKind,
    RendezvousTarget, ViewerRendezvous,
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

/// Time the STUN servers get to answer.
const STUN_WAIT: Duration = Duration::from_secs(2);

/// The endpoint a session connection runs on, kept as long as the
/// connection.
pub enum Endpoint {
    /// Made for this one connection.
    Owned(QuicClient),
    /// The connection code's endpoint, used again for every try.
    Shared(Arc<QuicClient>),
}

/// Dials a host from its connection code, with no server.
pub struct InviteDialer {
    client: Arc<QuicClient>,
    targets: Vec<(SocketAddr, PathKind)>,
    options: DialOptions,
}

impl InviteDialer {
    /// Binds the endpoint every try uses, asks public STUN servers for its
    /// public address and logs the reply code for the host.
    ///
    /// # Errors
    /// [`ViewerError::Network`] if no endpoint can be bound or TLS cannot be
    /// set up.
    pub async fn start(invite: &Invite, initial_mtu: u16) -> Result<Self, ViewerError> {
        let net = |e: &dyn std::fmt::Display| ViewerError::Network(e.to_string());
        let client = QuicClient::bind_ephemeral().map_err(|e| net(&e))?;
        let local = client.local_addr().map_err(|e| net(&e))?;
        let servers = renderd_net::public_servers(local.is_ipv6()).await;
        let public = client.public_addrs(&servers, STUN_WAIT).await;
        if public.is_empty() {
            tracing::warn!(
                "No public STUN server answered; the reply code has only this computer's own addresses"
            );
        }
        let reply = Invite::new(InviteKind::Viewer, candidates(local.port(), &public));
        tracing::info!(
            reply = %reply,
            "Reply code for the host: {reply}. If the viewer does not connect in a few seconds, paste it on the host."
        );

        let targets = invite
            .addrs
            .iter()
            .map(|addr| {
                let kind = if is_nearby(addr) {
                    PathKind::DirectLan
                } else {
                    PathKind::DirectPublic
                };
                (*addr, kind)
            })
            .collect();
        let tls = ClientTlsConfig::with_insecure_skip_verify().map_err(|e| net(&e))?;
        Ok(Self {
            client: Arc::new(client),
            targets,
            options: DialOptions::new(tls, HOST_SERVER_NAME, initial_mtu),
        })
    }

    /// The endpoint every try runs on.
    #[must_use]
    pub fn client(&self) -> Arc<QuicClient> {
        Arc::clone(&self.client)
    }

    /// One round: punches towards every address in the code and tries a
    /// handshake to each.
    ///
    /// # Errors
    /// [`ViewerError::Network`] when no address answered this round.
    pub async fn dial(&self) -> Result<(quinn::Connection, PathKind), ViewerError> {
        dial_direct(&self.client, &self.targets, &self.options)
            .await
            .ok_or_else(|| {
                ViewerError::Network("no address in the connection code answered".to_string())
            })
    }
}
