//! Renderd Viewer executable entrypoint.

use clap::Parser;
use renderd_viewer::{parse_host_arg, App, LogFormat, ViewerAppConfig, ViewerCli};
use tracing_subscriber::EnvFilter;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = ViewerCli::parse();

    // Listing hosts prints JSON on stdout, so nothing else may write there.
    if let Some(seconds) = cli.list_hosts {
        let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .init();
        let hosts = renderd_viewer::discovery::list_hosts(std::time::Duration::from_secs(seconds))?;
        println!("{}", serde_json::to_string(&hosts)?);
        return Ok(());
    }

    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(&cli.log_level));
    // The desktop app reads this. If it is gone, its log is too, and
    // reporting that where nobody reads either would end the thread that was
    // about to close the window.
    let log = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .log_internal_errors(false);
    match cli.log_format {
        LogFormat::Text => log.init(),
        LogFormat::Json => log.json().init(),
    }

    let mut config = ViewerAppConfig::load().unwrap_or_else(|e| {
        tracing::warn!("Falling back to default viewer config: {e}");
        ViewerAppConfig::default()
    });

    if let Some(ref host) = cli.host {
        let addr = parse_host_arg(host)?;
        tracing::info!(host_addr = %addr, "Host address supplied on the command line; skipping mDNS discovery");
        config.manual_host = Some(addr);
    }

    if let Some(server) = cli.rendezvous.clone() {
        config.config.network.rendezvous = Some(server);
    }
    if let Some(ref code) = cli.code {
        let code = renderd_rendezvous::HostCode::parse(code)
            .map_err(|e| format!("--code '{code}' is not a host code: {e}"))?;
        if config.config.network.rendezvous.is_none() {
            return Err(
                "--code needs a rendezvous server: pass --rendezvous <host:port> \
                 or set network.rendezvous"
                    .into(),
            );
        }
        tracing::info!(%code, "Host code supplied; reaching the host through the rendezvous server");
        config.host_code = Some(code);
    }

    if let Some(ref text) = cli.invite {
        let invite = renderd_rendezvous::Invite::parse(text)
            .map_err(|e| format!("--invite is not a connection code: {e}"))?;
        if invite.kind != renderd_rendezvous::InviteKind::Host {
            return Err("--invite needs the host's connection code, not a reply code".into());
        }
        tracing::info!(
            addrs = ?invite.addrs,
            "Connection code supplied; dialling the host with no server"
        );
        config.invite = Some(invite);
    }

    config.decoder_backend = cli.decoder;
    config.codec_choice = cli.codec;
    config.renderer_choice = cli.renderer;
    config.exit_with_parent = cli.exit_with_parent;
    config.pairing_pin.clone_from(&cli.pin);
    cli.apply_feature_flags(&mut config.config.viewer);

    if cli.fullscreen {
        config.fullscreen = true;
    }
    if let Some(width) = cli.width {
        config.window_width = width;
    }
    if let Some(height) = cli.height {
        config.window_height = height;
    }

    if let Some(ref path) = cli.latency_csv {
        renderd_viewer::latency::install(path)
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        tracing::info!(path = %path.display(), "Writing per-frame latency CSV");
    }

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        manual_host = ?config.manual_host,
        host_code = ?config.host_code.map(|c| c.to_string()),
        "Starting Renderd Viewer..."
    );

    let app = App::new(config);
    let result = app.run();
    renderd_viewer::latency::finish();
    result?;

    Ok(())
}
