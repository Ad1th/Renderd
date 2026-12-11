//! Finds, downloads and installs new releases.
//!
//! The checks that make an update safe are in [`renderd_desktop::update`].
//! This module does the network and the platform's install step:
//!
//! - Windows runs the signed manifest's installer silently and quits; the
//!   installer starts the new app when it is done.
//! - macOS unpacks the new `Renderd.app` next to the running one, swaps the
//!   two, opens the new one and quits.
//! - Linux packages belong to the package manager (or `install.sh`), so the
//!   app opens the release page instead.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;

use renderd_desktop::update::{
    self, asset_url, latest_url, release_page, Asset, HashCheck, Offer, MANIFEST_NAME,
    MAX_ASSET_BYTES, MAX_MANIFEST_BYTES, SIGNATURE_NAME,
};

/// Public half of the release signing key. See `tools/update-key`.
const PUBLIC_KEY: &str = include_str!("../update-key.pub");

/// How long any one request may take before it is given up.
const TIMEOUT: Duration = Duration::from_secs(60);

/// What the window shows about updates.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum UpdateStatus {
    /// This is the newest release.
    Current,
    /// A newer release can be installed from the app.
    Ready {
        /// The new version.
        version: String,
    },
    /// A newer release exists; the user installs it from its page.
    Manual {
        /// The new version.
        version: String,
        /// Page of the release.
        url: String,
    },
    /// Checking is not possible or failed.
    Unavailable {
        /// One sentence for the window.
        reason: String,
    },
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .user_agent(concat!("renderd-desktop/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn fetch_small(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, String> {
    let response = agent.get(url).call().map_err(|error| error.to_string())?;
    let mut body = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|error| error.to_string())?;
    if body.len() as u64 > MAX_MANIFEST_BYTES {
        return Err("the answer was too large".to_string());
    }
    Ok(body)
}

/// Downloads and checks the newest manifest, then decides what to offer.
fn find() -> Result<Offer, String> {
    let key = update::parse_public_key(PUBLIC_KEY).map_err(|error| error.to_string())?;
    let agent = agent();
    let manifest = fetch_small(&agent, &latest_url(MANIFEST_NAME))
        .map_err(|error| format!("Could not reach GitHub: {error}"))?;
    let signature = fetch_small(&agent, &latest_url(SIGNATURE_NAME))
        .map_err(|error| format!("Could not reach GitHub: {error}"))?;
    let manifest =
        update::verify_manifest(&key, &manifest, &signature).map_err(|error| error.to_string())?;
    update::offer(
        &manifest,
        env!("CARGO_PKG_VERSION"),
        &update::platform_key(),
    )
    .map_err(|error| error.to_string())
}

/// Asks GitHub for the newest release.
pub fn check() -> UpdateStatus {
    match find() {
        Ok(Offer::UpToDate) => UpdateStatus::Current,
        Ok(Offer::Install { version, .. }) => UpdateStatus::Ready {
            version: version.to_string(),
        },
        Ok(Offer::Download { version, tag }) => UpdateStatus::Manual {
            version: version.to_string(),
            url: release_page(&tag),
        },
        Err(reason) => UpdateStatus::Unavailable { reason },
    }
}

/// Folder the download goes to. It is next to the app on macOS, so the
/// final move never crosses disks.
fn download_dir() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join(format!("renderd-update-{}", std::process::id()));
    fs::create_dir_all(&dir).map_err(|error| format!("Could not make a folder: {error}"))?;
    Ok(dir)
}

/// Downloads `asset` into `dir` and checks it against the manifest.
fn download(tag: &str, asset: &Asset, dir: &Path) -> Result<PathBuf, String> {
    if asset.size > MAX_ASSET_BYTES {
        return Err("The update is too large.".to_string());
    }
    let response = agent()
        .get(&asset_url(tag, &asset.name))
        .call()
        .map_err(|error| format!("Could not download the update: {error}"))?;
    let mut reader = response
        .into_body()
        .into_reader()
        .take(asset.size.saturating_add(1));
    let path = dir.join(&asset.name);
    let mut file =
        File::create(&path).map_err(|error| format!("Could not save the update: {error}"))?;
    let mut check = HashCheck::default();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| format!("The download stopped: {error}"))?;
        if read == 0 {
            break;
        }
        check.update(&buffer[..read]);
        file.write_all(&buffer[..read])
            .map_err(|error| format!("Could not save the update: {error}"))?;
    }
    file.sync_all()
        .map_err(|error| format!("Could not save the update: {error}"))?;
    drop(file);
    if let Err(error) = check.finish(asset) {
        let _ = fs::remove_file(&path);
        return Err(error.to_string());
    }
    Ok(path)
}

/// Downloads, checks and starts installing the newest release.
///
/// On success the caller must quit the app, so the installer can replace it.
///
/// # Errors
/// Returns one sentence for the window.
pub fn install() -> Result<(), String> {
    let Offer::Install { tag, asset, .. } = find()? else {
        return Err("There is no update to install.".to_string());
    };
    let dir = download_dir()?;
    let file = download(&tag, &asset, &dir)?;
    apply(&file, &dir)
}

/// Runs the Windows installer without its wizard. `/relaunch=1` makes it
/// start the new app at the end (see `tools/package-windows/renderd.iss`).
#[cfg(target_os = "windows")]
fn apply(file: &Path, _dir: &Path) -> Result<(), String> {
    std::process::Command::new(file)
        .args([
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/CLOSEAPPLICATIONS",
            "/relaunch=1",
        ])
        .spawn()
        .map(drop)
        .map_err(|error| format!("Could not start the installer: {error}"))
}

/// The `.app` folder the running app lives in.
#[cfg(target_os = "macos")]
fn running_bundle() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let bundle = exe
        .ancestors()
        .nth(3)
        .filter(|path| path.extension().is_some_and(|ext| ext == "app"))
        .ok_or("Renderd is not running from an app, so it cannot update itself.")?;
    Ok(bundle.to_path_buf())
}

/// Swaps the running `Renderd.app` for the one in the zip and opens it.
#[cfg(target_os = "macos")]
fn apply(file: &Path, dir: &Path) -> Result<(), String> {
    use std::process::Command;

    let bundle = running_bundle()?;
    let parent = bundle.parent().ok_or("The app has no folder.")?;

    // Unpack beside the app, so the swap is two renames on one disk.
    let staging = parent.join(format!(".renderd-update-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    let unpacked = Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(file)
        .arg(&staging)
        .status()
        .map_err(|error| format!("Could not unpack the update: {error}"))?;
    let new_bundle = staging.join("Renderd.app");
    if !unpacked.success() || !new_bundle.join("Contents/MacOS/renderd").is_file() {
        let _ = fs::remove_dir_all(&staging);
        return Err("The update has no Renderd.app inside.".to_string());
    }

    let old = parent.join(format!(".Renderd-old-{}.app", std::process::id()));
    fs::rename(&bundle, &old).map_err(|error| {
        let _ = fs::remove_dir_all(&staging);
        format!("Could not replace the app (is the folder read-only?): {error}")
    })?;
    if let Err(error) = fs::rename(&new_bundle, &bundle) {
        // Put the old app back, so a failed update leaves a working one.
        let _ = fs::rename(&old, &bundle);
        let _ = fs::remove_dir_all(&staging);
        return Err(format!("Could not move the new app into place: {error}"));
    }
    let _ = fs::remove_dir_all(&old);
    let _ = fs::remove_dir_all(&staging);
    let _ = fs::remove_dir_all(dir);

    Command::new("/usr/bin/open")
        .arg("-n")
        .arg(&bundle)
        .spawn()
        .map(drop)
        .map_err(|error| format!("Updated. Open Renderd again: {error}"))
}

/// Linux releases have no entry in the manifest, so this is never reached.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn apply(_file: &Path, _dir: &Path) -> Result<(), String> {
    Err("Install the update from its release page.".to_string())
}

/// Opens `url` in the default browser.
///
/// # Errors
/// Returns one sentence for the window.
pub fn open_page(url: &str) -> Result<(), String> {
    if !url.starts_with("https://github.com/") {
        return Err("Refused to open that page.".to_string());
    }
    let mut command = if cfg!(target_os = "macos") {
        std::process::Command::new("/usr/bin/open")
    } else if cfg!(target_os = "windows") {
        let mut command = std::process::Command::new("rundll32");
        command.arg("url.dll,FileProtocolHandler");
        command
    } else {
        std::process::Command::new("xdg-open")
    };
    command
        .arg(url)
        .spawn()
        .map(drop)
        .map_err(|error| format!("Could not open the browser: {error}"))
}
