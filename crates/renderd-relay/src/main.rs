//! `renderd-relay`: runs a Renderd rendezvous server and relay together.

use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::Parser;
use renderd_relay::{Identity, Relay, RelayLimits};
use renderd_rendezvous::{RelayAllocator, RendezvousLimits, RendezvousServer};
use tracing_subscriber::EnvFilter;

/// Renderd rendezvous server and relay.
///
/// Hosts register a short code on the rendezvous port; viewers look the code
/// up and both sides connect straight to each other. When no direct path
/// works, the session goes through the relay port. Open both UDP ports.
#[derive(Debug, Parser)]
#[command(name = "renderd-relay", version, about, long_about = None)]
struct Cli {
    /// UDP address of the rendezvous server (QUIC).
    #[arg(long, env = "RENDERD_RELAY_LISTEN", default_value = "0.0.0.0:7300")]
    listen: SocketAddr,

    /// UDP address the relay binds.
    #[arg(
        long,
        env = "RENDERD_RELAY_RELAY_LISTEN",
        default_value = "0.0.0.0:7301"
    )]
    relay_listen: SocketAddr,

    /// Public address of the relay that hosts and viewers send to, such as
    /// 203.0.113.7:7301. Needed when --relay-listen is 0.0.0.0 or [::].
    #[arg(long, env = "RENDERD_RELAY_PUBLIC_ADDR")]
    relay_public_addr: Option<SocketAddr>,

    /// Run the rendezvous server only, with no relay.
    #[arg(long, env = "RENDERD_RELAY_NO_RELAY")]
    no_relay: bool,

    /// PEM certificate chain for the rendezvous server. Needs --key.
    #[arg(long, env = "RENDERD_RELAY_CERT", requires = "key")]
    cert: Option<PathBuf>,

    /// PEM private key for --cert.
    #[arg(long, env = "RENDERD_RELAY_KEY", requires = "cert")]
    key: Option<PathBuf>,

    /// Directory for the generated certificate when --cert is not given.
    #[arg(
        long,
        env = "RENDERD_RELAY_STATE_DIR",
        default_value = "./renderd-relay-state"
    )]
    state_dir: PathBuf,

    /// Most relayed sessions at once.
    #[arg(long, env = "RENDERD_RELAY_MAX_SESSIONS", default_value_t = 64)]
    max_sessions: usize,

    /// Most relay tokens handed out and not yet used by both sides.
    #[arg(long, env = "RENDERD_RELAY_MAX_PENDING", default_value_t = 128)]
    max_pending: usize,

    /// Bytes per second one relayed session may use; more is dropped.
    #[arg(
        long,
        env = "RENDERD_RELAY_SESSION_BYTES_PER_SEC",
        default_value_t = 8_000_000
    )]
    session_bytes_per_sec: u64,

    /// Seconds without traffic before a relayed session is freed.
    #[arg(long, env = "RENDERD_RELAY_IDLE_TIMEOUT_SECS", default_value_t = 30)]
    idle_timeout_secs: u64,

    /// Largest datagram the relay forwards, in bytes.
    #[arg(long, env = "RENDERD_RELAY_MAX_DATAGRAM", default_value_t = 1500)]
    max_datagram: usize,

    /// Relay bind packets accepted per source IP per minute.
    #[arg(long, env = "RENDERD_RELAY_BINDS_PER_MINUTE", default_value_t = 120)]
    binds_per_minute: u32,

    /// Most hosts registered with the rendezvous server at once.
    #[arg(long, env = "RENDERD_RELAY_MAX_HOSTS", default_value_t = 10_000)]
    max_hosts: usize,

    /// Log filter, such as info, debug or `renderd_relay=debug`.
    #[arg(long, env = "RENDERD_RELAY_LOG_LEVEL", default_value = "info")]
    log_level: String,
}

impl Cli {
    fn relay_limits(&self) -> RelayLimits {
        RelayLimits {
            max_sessions: self.max_sessions,
            max_pending: self.max_pending,
            session_bytes_per_sec: self.session_bytes_per_sec,
            idle_timeout: Duration::from_secs(self.idle_timeout_secs),
            max_datagram: self.max_datagram,
            binds_per_minute: self.binds_per_minute,
            ..RelayLimits::default()
        }
    }

    fn rendezvous_limits(&self) -> RendezvousLimits {
        RendezvousLimits {
            max_hosts: self.max_hosts,
            ..RendezvousLimits::default()
        }
    }

    fn identity(&self) -> Result<Identity> {
        if let (Some(cert), Some(key)) = (&self.cert, &self.key) {
            return renderd_relay::load_pem(cert, key).context("could not load --cert and --key");
        }
        let identity = renderd_relay::load_or_create(&self.state_dir)
            .context("could not load or create the server certificate")?;
        if identity.created {
            tracing::info!(
                state_dir = %self.state_dir.display(),
                "Created a self-signed certificate; keep the state directory to keep its pin"
            );
        }
        Ok(identity)
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let filter = EnvFilter::try_new(&cli.log_level)
        .with_context(|| format!("invalid --log-level {:?}", cli.log_level))?;
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();

    if let Some(addr) = cli.relay_public_addr {
        if addr.ip().is_unspecified() || addr.port() == 0 {
            bail!("--relay-public-addr must be a reachable address and port, not {addr}");
        }
    }

    let relay = if cli.no_relay {
        tracing::info!("Relay turned off; only direct paths will work");
        None
    } else {
        let relay = Relay::bind(cli.relay_listen, cli.relay_limits())
            .await
            .with_context(|| format!("could not bind the relay to {}", cli.relay_listen))?;
        let relay = match cli.relay_public_addr {
            Some(addr) => relay.with_public_addr(Some(addr)),
            None => relay,
        };
        let local = relay.local_addr()?;
        if let Some(public) = relay.handle().public_addr() {
            tracing::info!(%local, %public, "Relay listening");
        } else {
            tracing::warn!(
                %local,
                "Relay listening, but --relay-public-addr is not set, so no relay is offered; set it to this server's public IP and relay port"
            );
        }
        Some(relay)
    };

    let identity = cli.identity()?;
    let pin = identity.pin();
    let tls = renderd_net::ServerTlsConfig::for_rendezvous(identity.chain, identity.key)
        .context("unusable server certificate")?;
    let allocator = relay
        .as_ref()
        .map(|relay| Arc::new(relay.handle()) as Arc<dyn RelayAllocator>);
    let server = RendezvousServer::new(cli.listen, tls, cli.rendezvous_limits(), allocator)
        .with_context(|| format!("could not start the rendezvous server on {}", cli.listen))?;
    tracing::info!(listen = %server.local_addr()?, "Rendezvous server listening");
    tracing::info!(
        "Certificate SHA-256 pin: {pin}  (set network.rendezvous_pin_sha256 = \"{pin}\" on hosts and viewers)"
    );

    let relaying = async {
        match &relay {
            Some(relay) => relay.run().await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        () = server.run() => tracing::warn!("Rendezvous server stopped"),
        () = relaying => tracing::warn!("Relay stopped"),
        signal = shutdown_signal() => {
            signal?;
            tracing::info!("Shutting down");
        }
    }
    server.close();
    // Give the closing frames a moment to leave.
    tokio::time::sleep(Duration::from_millis(200)).await;
    Ok(())
}

/// Resolves on Ctrl-C, or SIGTERM on Unix.
async fn shutdown_signal() -> Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).context("could not listen for SIGTERM")?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result.context("could not listen for Ctrl-C")?,
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c()
        .await
        .context("could not listen for Ctrl-C")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn test_cli_is_valid_and_defaults_match_the_docs() {
        Cli::command().debug_assert();
        let cli = Cli::try_parse_from(["renderd-relay"]).unwrap();
        assert_eq!(cli.listen, "0.0.0.0:7300".parse().unwrap());
        assert_eq!(cli.relay_listen, "0.0.0.0:7301".parse().unwrap());
        assert!(cli.relay_public_addr.is_none());
        assert_eq!(cli.relay_limits(), RelayLimits::default());
    }

    #[test]
    fn test_cert_needs_key() {
        assert!(Cli::try_parse_from(["renderd-relay", "--cert", "c.pem"]).is_err());
        assert!(
            Cli::try_parse_from(["renderd-relay", "--cert", "c.pem", "--key", "k.pem"]).is_ok()
        );
    }
}
