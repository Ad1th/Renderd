//! Keeps the host reachable through a rendezvous server.
//!
//! The host registers its code from the session endpoint's own UDP port.
//! When a viewer asks for the code, the server tells the host where the
//! viewer is; the host punches towards it and, when the server offered a
//! relay, binds the same port to the relay. The viewer's QUIC connection then
//! arrives at the normal accept loop by whichever path worked.

use std::sync::Arc;
use std::time::Duration;

use renderd_net::QuicServer;
use renderd_rendezvous::ratelimit::{Rate, TokenBucket};
use renderd_rendezvous::{
    HostCode, HostRegistration, RegistrationEvent, RelayOffer, RendezvousTarget,
};

use crate::session::HostSession;

/// Gap between two relay bind packets.
const RELAY_REBIND_EVERY: Duration = Duration::from_secs(5);

/// How long the relay binding is refreshed while no session starts.
const RELAY_REBIND_FOR: Duration = Duration::from_secs(30);

/// Viewer notices the host acts on. Each one costs punch packets and maybe a
/// relay binding, and anyone who knows the code (or the server itself) can
/// send them, so they are capped.
const INCOMING_RATE: Rate = Rate {
    burst: 8,
    per_minute: 30,
};

/// Wait before resolving the server's name again after a failure.
const RESOLVE_RETRY: Duration = Duration::from_secs(30);

/// What the host needs to stay registered.
#[derive(Debug, Clone)]
pub struct RendezvousSettings {
    /// The server, as `host:port`.
    pub server: String,
    /// SHA-256 of the server certificate, as hex.
    pub pin_sha256: Option<String>,
    /// Whether to bind to the relay the server offers.
    pub relay_allowed: bool,
}

impl RendezvousSettings {
    /// The settings from `[network]`, or `None` when no server is set.
    #[must_use]
    pub fn from_config(network: &renderd_config::NetworkConfig) -> Option<Self> {
        network.rendezvous.as_ref().map(|server| Self {
            server: server.clone(),
            pin_sha256: network.rendezvous_pin_sha256.clone(),
            relay_allowed: network.relay_allowed,
        })
    }
}

/// The command a viewer runs to reach this host through `server`.
#[must_use]
pub fn viewer_command(server: &str, code: HostCode) -> String {
    format!("renderd-viewer --rendezvous {server} --code {code}")
}

/// Registers `code` from `server`'s port and answers viewers until the
/// runtime stops.
pub async fn run(
    server: Arc<QuicServer>,
    settings: RendezvousSettings,
    code: HostCode,
    session: HostSession,
) {
    let target = loop {
        match RendezvousTarget::resolve(&settings.server).await {
            Ok(target) => break target,
            Err(e) => {
                tracing::warn!(
                    server = %settings.server,
                    "Could not resolve the rendezvous server ({e}); retrying in {} s",
                    RESOLVE_RETRY.as_secs()
                );
                tokio::time::sleep(RESOLVE_RETRY).await;
            }
        }
    };
    let target = match &settings.pin_sha256 {
        Some(pin) => target.with_pin(pin.clone()),
        None => target,
    };

    let mut registration = HostRegistration::start(Arc::clone(&server), target, code, Vec::new());
    let mut incoming_budget = TokenBucket::new(INCOMING_RATE, std::time::Instant::now());
    while let Some(event) = registration.next().await {
        match event {
            RegistrationEvent::Registered { reflexive_addr } => {
                tracing::info!(
                    %code,
                    public_addr = %reflexive_addr,
                    "Registered with the rendezvous server. Connect the viewer with:  {}",
                    viewer_command(&settings.server, code)
                );
            }
            RegistrationEvent::Incoming(viewer) => {
                tracing::info!(
                    viewer = %viewer.viewer_reflexive,
                    relay_offered = viewer.relay.is_some(),
                    "A viewer is looking for this host through the rendezvous server"
                );
                if !session.is_idle() {
                    tracing::info!("A session is already active; the viewer will be refused");
                    continue;
                }
                if !incoming_budget.try_take(std::time::Instant::now()) {
                    tracing::warn!("Too many viewers are looking for this host; ignoring one");
                    continue;
                }
                let punching = Arc::clone(&server);
                let targets = viewer.candidates();
                tokio::spawn(async move { punching.punch(&targets).await });
                match viewer.relay {
                    Some(relay) if settings.relay_allowed => {
                        tokio::spawn(keep_relay_bound(
                            Arc::clone(&server),
                            relay,
                            session.clone(),
                        ));
                    }
                    Some(_) => tracing::debug!("relay offered but relay_allowed is off"),
                    None => {}
                }
            }
            RegistrationEvent::Refused { kind, message } => {
                tracing::warn!(
                    ?kind,
                    %message,
                    "The rendezvous server refused this host; retrying"
                );
            }
            RegistrationEvent::Lost { reason } => {
                tracing::warn!(%reason, "Lost the rendezvous server; reconnecting");
            }
        }
    }
}

/// Binds the session port to `relay` and keeps the binding (and the NAT
/// mapping on the way) alive until a session starts or the time is up.
async fn keep_relay_bound(server: Arc<QuicServer>, relay: RelayOffer, session: HostSession) {
    let Some(packet) = relay.bind_packet() else {
        tracing::warn!(relay = %relay.addr, "The relay offer has a malformed token; ignoring it");
        return;
    };
    let deadline = tokio::time::Instant::now() + RELAY_REBIND_FOR;
    loop {
        if let Err(e) = server.send_raw(relay.addr, &packet).await {
            tracing::warn!(relay = %relay.addr, "Could not send the relay bind packet: {e}");
        }
        tokio::time::sleep(RELAY_REBIND_EVERY).await;
        if !session.is_idle() || tokio::time::Instant::now() >= deadline {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_settings_follow_the_config() {
        let mut network = renderd_config::NetworkConfig::default();
        assert!(RendezvousSettings::from_config(&network).is_none());

        network.rendezvous = Some("relay.example.com:7300".to_string());
        network.relay_allowed = false;
        let settings = RendezvousSettings::from_config(&network).unwrap();
        assert_eq!(settings.server, "relay.example.com:7300");
        assert!(settings.pin_sha256.is_none());
        assert!(!settings.relay_allowed);
    }

    #[test]
    fn test_viewer_command_names_server_and_code() {
        let code = HostCode::parse("ABCD-EFGH").unwrap();
        assert_eq!(
            viewer_command("relay.example.com:7300", code),
            "renderd-viewer --rendezvous relay.example.com:7300 --code ABCD-EFGH"
        );
    }
}
