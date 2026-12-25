//! Integration tests validating default TOML configuration templates.

use std::path::PathBuf;

use renderd_config::{ConfigBuilder, ValidateConfig};

#[test]
fn test_host_default_template_validates() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root_dir = manifest_dir.parent().unwrap().parent().unwrap();
    let host_template = root_dir.join("templates").join("renderd-host.default.toml");

    assert!(
        host_template.exists(),
        "Host template missing at {}",
        host_template.display()
    );

    let config = ConfigBuilder::new()
        .add_file(&host_template)
        .build()
        .expect("Failed to parse host default template");

    config
        .validate()
        .expect("Host default template failed validation rules");

    // The template is what people copy; it must not drift from the defaults the
    // code ships with (it once still said 30/60 Mbps after the code moved to 8/10).
    let defaults = renderd_config::RenderdConfig::default();
    assert_eq!(
        config.host, defaults.host,
        "template [host] differs from defaults"
    );
    assert_eq!(
        config.abr, defaults.abr,
        "template [abr] differs from defaults"
    );
    assert_eq!(
        config.network, defaults.network,
        "template [network] differs from defaults"
    );
    assert_eq!(
        config.crypto, defaults.crypto,
        "template [crypto] differs from defaults"
    );
}

#[test]
fn test_viewer_default_template_validates() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root_dir = manifest_dir.parent().unwrap().parent().unwrap();
    let viewer_template = root_dir
        .join("templates")
        .join("renderd-viewer.default.toml");

    assert!(
        viewer_template.exists(),
        "Viewer template missing at {}",
        viewer_template.display()
    );

    let config = ConfigBuilder::new()
        .add_file(&viewer_template)
        .build()
        .expect("Failed to parse viewer default template");

    assert_eq!(config.viewer.window_width, 1920);
    assert_eq!(config.viewer.window_height, 1080);
    assert!(config.viewer.vsync);
    assert_eq!(
        config.viewer,
        renderd_config::RenderdConfig::default().viewer,
        "template [viewer] differs from defaults"
    );
}

/// PIN pairing is on unless the config turns it off by its own name. The old
/// `require_auth` key never did anything, so it must not turn pairing off.
#[test]
fn test_pairing_is_on_unless_require_pairing_is_false() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.toml");
    std::fs::write(&path, "[crypto]\nrequire_auth = false\n").unwrap();
    let config = ConfigBuilder::new().add_file(&path).build().unwrap();
    assert!(config.crypto.require_pairing);

    std::fs::write(&path, "[crypto]\nrequire_pairing = false\n").unwrap();
    let config = ConfigBuilder::new().add_file(&path).build().unwrap();
    assert!(!config.crypto.require_pairing);
}

/// A config written before rendezvous existed still loads, with rendezvous
/// off and the relay allowed.
#[test]
fn test_old_network_section_loads_with_rendezvous_off() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.toml");
    std::fs::write(
        &path,
        "[network]\nbind_address = \"0.0.0.0\"\nlisten_port = 4433\nquic_mtu = 1350\nconnect_timeout_ms = 5000\n",
    )
    .unwrap();
    let config = ConfigBuilder::new().add_file(&path).build().unwrap();
    assert!(config.network.rendezvous.is_none());
    assert!(config.network.rendezvous_pin_sha256.is_none());
    assert!(config.network.relay_allowed);
}

#[test]
fn test_rendezvous_settings_parse() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rendezvous.toml");
    std::fs::write(
        &path,
        "[network]\nrendezvous = \"relay.example.com:7300\"\nrelay_allowed = false\n",
    )
    .unwrap();
    let config = ConfigBuilder::new().add_file(&path).build().unwrap();
    config.validate().unwrap();
    assert_eq!(
        config.network.rendezvous.as_deref(),
        Some("relay.example.com:7300")
    );
    assert!(!config.network.relay_allowed);
    assert_eq!(config.network.listen_port, 4433, "other keys keep defaults");
}
