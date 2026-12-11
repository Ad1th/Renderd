//! Opening the session to a host the rendezvous server pointed at.
//!
//! The viewer tries every address the host gave, LAN addresses first, from
//! the one [`QuicClient`] it used for the rendezvous request: that is the
//! port the host punches towards. The first QUIC handshake that completes
//! wins and the others are closed. If none completes and the server offered
//! a relay, the viewer binds its port to the relay and connects through it.

use std::fmt;
use std::net::SocketAddr;
use std::time::Duration;

use futures_util::stream::{FuturesUnordered, StreamExt};
use futures_util::FutureExt;
use renderd_net::QuicClient;

use crate::client::PeerInfo;
use crate::error::RendezvousError;
use crate::protocol::MAX_LOCAL_ADDRS;

/// Time one direct address has to complete the QUIC handshake.
pub const DIRECT_TIMEOUT: Duration = Duration::from_secs(3);

/// Gap between starting one direct address and the next.
pub const DIRECT_STAGGER: Duration = Duration::from_millis(100);

/// Time the relayed QUIC handshake has to complete.
pub const RELAY_TIMEOUT: Duration = Duration::from_secs(5);

/// How many times the relay bind packet is sent before connecting.
pub const RELAY_BIND_TRIES: u32 = 3;

/// Gap between two relay bind packets.
pub const RELAY_BIND_GAP: Duration = Duration::from_millis(200);

/// Which path a session took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    /// Straight to one of the host's LAN addresses.
    DirectLan,
    /// Straight to the host's public address, through its NAT.
    DirectPublic,
    /// Through the relay the rendezvous server offered.
    Relay,
}

impl PathKind {
    /// Short name for logs: `direct-lan`, `direct-public` or `relay`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DirectLan => "direct-lan",
            Self::DirectPublic => "direct-public",
            Self::Relay => "relay",
        }
    }
}

impl fmt::Display for PathKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How [`dial_host`] connects.
#[derive(Debug, Clone)]
pub struct DialOptions {
    /// TLS configuration for the session. Renderd viewers skip certificate
    /// checks here; PIN pairing authenticates the host.
    pub tls: rustls::ClientConfig,
    /// TLS server name to send.
    pub server_name: String,
    /// Starting path MTU, in bytes.
    pub initial_mtu: u16,
    /// Time each direct address gets.
    pub direct_timeout: Duration,
    /// Gap between starting direct addresses.
    pub direct_stagger: Duration,
    /// Time the relayed handshake gets.
    pub relay_timeout: Duration,
    /// Whether the relay may be used at all.
    pub relay_allowed: bool,
}

impl DialOptions {
    /// Options with the default timings.
    #[must_use]
    pub fn new(
        tls: rustls::ClientConfig,
        server_name: impl Into<String>,
        initial_mtu: u16,
    ) -> Self {
        Self {
            tls,
            server_name: server_name.into(),
            initial_mtu,
            direct_timeout: DIRECT_TIMEOUT,
            direct_stagger: DIRECT_STAGGER,
            relay_timeout: RELAY_TIMEOUT,
            relay_allowed: true,
        }
    }
}

/// The direct addresses to try for `peer`, LAN addresses first, each with
/// the path it stands for and no repeats.
#[must_use]
pub fn direct_candidates(peer: &PeerInfo) -> Vec<(SocketAddr, PathKind)> {
    let mut out: Vec<(SocketAddr, PathKind)> = Vec::new();
    for &addr in peer.host_local_addrs.iter().take(MAX_LOCAL_ADDRS) {
        if addr != peer.host_reflexive && !out.iter().any(|(a, _)| *a == addr) {
            out.push((addr, PathKind::DirectLan));
        }
    }
    out.push((peer.host_reflexive, PathKind::DirectPublic));
    out
}

/// Opens the session to the host `peer` describes.
///
/// Punches towards every host address while the direct handshakes run, then
/// falls back to the relay when `options` allow it and the server offered
/// one. Use the same `client` that made the rendezvous request.
///
/// # Errors
/// [`RendezvousError::Unreachable`] when no path completed a handshake.
pub async fn dial_host(
    client: &QuicClient,
    peer: &PeerInfo,
    options: &DialOptions,
) -> Result<(quinn::Connection, PathKind), RendezvousError> {
    let candidates = direct_candidates(peer);
    if let Some(won) = dial_direct(client, &candidates, options).await {
        return Ok(won);
    }

    let relay = match &peer.relay {
        Some(relay) if options.relay_allowed => relay,
        Some(_) => {
            return Err(RendezvousError::Unreachable(
                "no direct path worked and the relay is turned off".to_string(),
            ))
        }
        None => {
            return Err(RendezvousError::Unreachable(
                "no direct path worked and the server offered no relay".to_string(),
            ))
        }
    };
    let packet = relay.bind_packet().ok_or_else(|| {
        RendezvousError::Unexpected("the relay offer has a malformed token".to_string())
    })?;
    tracing::info!(relay = %relay.addr, "No direct path to the host; trying the relay");
    for i in 0..RELAY_BIND_TRIES {
        if i > 0 {
            tokio::time::sleep(RELAY_BIND_GAP).await;
        }
        client.send_raw(relay.addr, &packet).await?;
    }
    match tokio::time::timeout(
        options.relay_timeout,
        client.connect_with_mtu(
            relay.addr,
            &options.server_name,
            options.tls.clone(),
            options.initial_mtu,
        ),
    )
    .await
    {
        Ok(Ok(connection)) => Ok((connection, PathKind::Relay)),
        Ok(Err(e)) => Err(RendezvousError::Unreachable(format!(
            "no direct path worked and the relay failed: {e}"
        ))),
        Err(_) => Err(RendezvousError::Unreachable(
            "no direct path worked and the relay did not answer in time".to_string(),
        )),
    }
}

/// Punches towards every candidate while a handshake to each runs, and
/// returns the first connection that completes.
pub async fn dial_direct(
    client: &QuicClient,
    candidates: &[(SocketAddr, PathKind)],
    options: &DialOptions,
) -> Option<(quinn::Connection, PathKind)> {
    let targets: Vec<SocketAddr> = candidates.iter().map(|(addr, _)| *addr).collect();
    let race = race_direct(client, candidates, options);
    tokio::pin!(race);
    let punch = client.punch(&targets);
    tokio::pin!(punch);
    let mut punching = true;
    loop {
        tokio::select! {
            won = &mut race => break won,
            () = &mut punch, if punching => punching = false,
        }
    }
}

/// Starts a handshake to each candidate, `direct_stagger` apart, and returns
/// the first one that completes. Handshakes still running are abandoned and
/// any that complete late are closed.
async fn race_direct(
    client: &QuicClient,
    candidates: &[(SocketAddr, PathKind)],
    options: &DialOptions,
) -> Option<(quinn::Connection, PathKind)> {
    let mut attempts: FuturesUnordered<_> = candidates
        .iter()
        .zip(0_u32..)
        .map(|(&(addr, kind), i)| async move {
            tokio::time::sleep(options.direct_stagger * i).await;
            let result = tokio::time::timeout(
                options.direct_timeout,
                client.connect_with_mtu(
                    addr,
                    &options.server_name,
                    options.tls.clone(),
                    options.initial_mtu,
                ),
            )
            .await;
            match result {
                Ok(Ok(connection)) => Some((connection, kind)),
                Ok(Err(e)) => {
                    tracing::debug!(%addr, path = %kind, "direct path failed: {e}");
                    None
                }
                Err(_) => {
                    tracing::debug!(%addr, path = %kind, "direct path timed out");
                    None
                }
            }
        })
        .collect();

    while let Some(result) = attempts.next().await {
        if let Some(won) = result {
            // Handshakes that already finished would hold a second
            // connection open on the host; close them.
            while let Some(Some(late)) = attempts.next().now_or_never() {
                if let Some((late, _)) = late {
                    late.close(quinn::VarInt::from_u32(0), b"other-path");
                }
            }
            return Some(won);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::RelayOffer;

    #[test]
    fn test_lan_addresses_come_first_without_repeats() {
        let public: SocketAddr = "203.0.113.5:4433".parse().unwrap();
        let lan: SocketAddr = "192.168.1.5:4433".parse().unwrap();
        let peer = PeerInfo {
            host_reflexive: public,
            host_local_addrs: vec![lan, public, lan],
            relay: Some(RelayOffer::new(
                "198.51.100.1:7301".parse().unwrap(),
                [1; 16],
            )),
        };
        assert_eq!(
            direct_candidates(&peer),
            vec![(lan, PathKind::DirectLan), (public, PathKind::DirectPublic)]
        );
    }

    #[test]
    fn test_path_names() {
        assert_eq!(PathKind::DirectLan.to_string(), "direct-lan");
        assert_eq!(PathKind::DirectPublic.to_string(), "direct-public");
        assert_eq!(PathKind::Relay.to_string(), "relay");
    }
}
