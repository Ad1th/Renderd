//! Release side of Renderd's signed updates.
//!
//! ```text
//! update-key new                          make a key pair (once)
//! update-key manifest TAG DIR OUT         write latest.json for the files in DIR
//! update-key sign FILE                    write FILE.sig with the key in RENDERD_UPDATE_KEY
//! update-key verify FILE                  check FILE.sig against update-key.pub
//! ```
//!
//! `new` writes the private key to `~/.renderd/update-signing-key` (only the
//! owner can read it) and the public key into
//! `crates/renderd-desktop/update-key.pub`. The private key then goes into
//! the repository secret `RENDERD_UPDATE_KEY`, where the release workflow
//! reads it. Keep a copy somewhere safe: without it, apps in the field can
//! never update again.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use renderd_update::{
    base64_decode, base64_encode, parse_public_key, platform_for_asset, Asset, Manifest, Version,
};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use sha2::{Digest, Sha256};

/// Environment variable that holds the private key (PKCS#8, base64).
const KEY_ENV: &str = "RENDERD_UPDATE_KEY";

fn public_key_file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/renderd-desktop/update-key.pub")
}

fn new_key() -> Result<(), String> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .ok_or("HOME is not set")?;
    let dir = PathBuf::from(home).join(".renderd");
    let private_path = dir.join("update-signing-key");
    if private_path.exists() {
        return Err(format!(
            "{} exists already. Move it away first if you really want a new key; apps that trust the old key will refuse updates signed by the new one.",
            private_path.display()
        ));
    }
    let pkcs8 =
        Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| "could not make a key")?;
    let pair =
        Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| "could not read the new key")?;

    fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    write_private(&private_path, &base64_encode(pkcs8.as_ref()))?;

    let public = base64_encode(pair.public_key().as_ref());
    let text = format!(
        "# Renderd update key: the Ed25519 public key that signs latest.json in each\n\
         # release, as 32 bytes of base64 on one line. Made by `cargo run -p update-key -- new`.\n\
         {public}\n"
    );
    fs::write(public_key_file(), text).map_err(|error| error.to_string())?;

    println!("Private key: {}", private_path.display());
    println!("Public key written to crates/renderd-desktop/update-key.pub");
    println!();
    println!("Next:");
    println!(
        "  1. gh secret set {KEY_ENV} --repo Ad1th/Renderd < {}",
        private_path.display()
    );
    println!(
        "     (or paste the file's one line at GitHub, Settings, Secrets and variables, Actions)"
    );
    println!("  2. Commit crates/renderd-desktop/update-key.pub");
    println!("  3. Keep a copy of the private key in a password manager.");
    Ok(())
}

#[cfg(unix)]
fn write_private(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| error.to_string())?;
    writeln!(file, "{text}").map_err(|error| error.to_string())
}

#[cfg(not(unix))]
fn write_private(path: &Path, text: &str) -> Result<(), String> {
    fs::write(path, format!("{text}\n")).map_err(|error| error.to_string())
}

fn sha256_and_size(path: &Path) -> Result<(String, u64), String> {
    let mut file = fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let read = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size += read as u64;
    }
    Ok((renderd_update::hex(&hasher.finalize()), size))
}

fn manifest(tag: &str, dir: &Path, out: &Path) -> Result<(), String> {
    let version = Version::parse(tag)
        .filter(|_| tag.starts_with('v'))
        .ok_or("TAG must look like v1.3.0")?;
    let mut assets = BTreeMap::new();
    let mut names: Vec<String> = fs::read_dir(dir)
        .map_err(|error| format!("{}: {error}", dir.display()))?
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort();
    for name in names {
        let Some(platform) = platform_for_asset(&name) else {
            continue;
        };
        let (sha256, size) = sha256_and_size(&dir.join(&name))?;
        if assets
            .insert(
                platform.to_string(),
                Asset {
                    name: name.clone(),
                    sha256,
                    size,
                },
            )
            .is_some()
        {
            return Err(format!("two files for {platform}"));
        }
        println!("{platform}: {name}");
    }
    let manifest = Manifest {
        version: version.to_string(),
        tag: tag.to_string(),
        assets,
    };
    let json = serde_json::to_string_pretty(&manifest).map_err(|error| error.to_string())?;
    fs::write(out, json + "\n").map_err(|error| error.to_string())
}

fn signature_path(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".sig");
    PathBuf::from(name)
}

fn sign(file: &Path) -> Result<(), String> {
    // A release tool, not the app: renderd-config has no say over its input.
    #[allow(clippy::disallowed_methods)]
    let key = std::env::var(KEY_ENV).map_err(|_| format!("{KEY_ENV} is not set"))?;
    let pkcs8 = base64_decode(key.trim()).ok_or_else(|| format!("{KEY_ENV} is not base64"))?;
    let pair = Ed25519KeyPair::from_pkcs8(&pkcs8)
        .map_err(|_| format!("{KEY_ENV} is not an Ed25519 key"))?;
    let bytes = fs::read(file).map_err(|error| format!("{}: {error}", file.display()))?;
    let signature = base64_encode(pair.sign(&bytes).as_ref());
    fs::write(signature_path(file), signature + "\n").map_err(|error| error.to_string())?;

    // Refuse to publish a signature the shipped app would not accept.
    let shipped = fs::read_to_string(public_key_file()).map_err(|error| error.to_string())?;
    let public = parse_public_key(&shipped).map_err(|error| error.to_string())?;
    if public.as_slice() != pair.public_key().as_ref() {
        return Err(
            "RENDERD_UPDATE_KEY does not match crates/renderd-desktop/update-key.pub".to_string(),
        );
    }
    verify(file)
}

fn verify(file: &Path) -> Result<(), String> {
    let shipped = fs::read_to_string(public_key_file()).map_err(|error| error.to_string())?;
    let public = parse_public_key(&shipped).map_err(|error| error.to_string())?;
    let bytes = fs::read(file).map_err(|error| error.to_string())?;
    let signature = fs::read(signature_path(file)).map_err(|error| error.to_string())?;
    let manifest = renderd_update::verify_manifest(&public, &bytes, &signature)
        .map_err(|error| error.to_string())?;
    println!(
        "{} is signed: {} with {} installers",
        file.display(),
        manifest.tag,
        manifest.assets.len()
    );
    Ok(())
}

fn run(args: &[String]) -> Result<(), String> {
    match args {
        [cmd] if cmd == "new" => new_key(),
        [cmd, tag, dir, out] if cmd == "manifest" => manifest(tag, Path::new(dir), Path::new(out)),
        [cmd, file] if cmd == "sign" => sign(Path::new(file)),
        [cmd, file] if cmd == "verify" => verify(Path::new(file)),
        _ => Err(
            "usage: update-key new | manifest TAG DIR OUT | sign FILE | verify FILE".to_string(),
        ),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("update-key: {error}");
            ExitCode::FAILURE
        }
    }
}
