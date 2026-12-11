//! Checks that a new release is real before the app installs it.
//!
//! Every release publishes `latest.json`, a small manifest that names the
//! installer for each platform with its SHA-256, and `latest.json.sig`, an
//! Ed25519 signature of the manifest's exact bytes. The release workflow signs
//! with a key that only the repository's secrets hold. The app carries the
//! public half (`update-key.pub`) and refuses a manifest the key did not sign,
//! a version that is not newer than its own, and a download whose hash does
//! not match.
//!
//! This crate holds the checks. Fetching and installing live in the desktop
//! app, and `tools/update-key` makes the key and signs releases.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Repository the releases come from.
pub const REPOSITORY: &str = "Ad1th/Renderd";

/// File name of the manifest in every release.
pub const MANIFEST_NAME: &str = "latest.json";

/// File name of the manifest's signature in every release.
pub const SIGNATURE_NAME: &str = "latest.json.sig";

/// Largest manifest or signature the app reads, in bytes.
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

/// Largest installer the app downloads, in bytes.
pub const MAX_ASSET_BYTES: u64 = 512 * 1024 * 1024;

/// URL of a file in the newest release.
#[must_use]
pub fn latest_url(name: &str) -> String {
    format!("https://github.com/{REPOSITORY}/releases/latest/download/{name}")
}

/// URL of a file in the release `tag`.
#[must_use]
pub fn asset_url(tag: &str, name: &str) -> String {
    format!("https://github.com/{REPOSITORY}/releases/download/{tag}/{name}")
}

/// Web page of the release `tag`.
#[must_use]
pub fn release_page(tag: &str) -> String {
    format!("https://github.com/{REPOSITORY}/releases/tag/{tag}")
}

/// A release version: `major.minor.patch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    /// Incompatible changes.
    pub major: u32,
    /// New features.
    pub minor: u32,
    /// Fixes.
    pub patch: u32,
}

impl Version {
    /// Reads `1.2.3` or `v1.2.3`. A pre-release suffix such as `-rc.1` is not
    /// accepted: the app only updates to full releases.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let text = text.strip_prefix('v').unwrap_or(text);
        let mut parts = text.split('.');
        let mut next = || -> Option<u32> {
            let part = parts.next()?;
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            part.parse().ok()
        };
        let version = Self {
            major: next()?,
            minor: next()?,
            patch: next()?,
        };
        parts.next().is_none().then_some(version)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// One downloadable file in the manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    /// File name in the release, such as `renderd-setup-v1.3.0-x86_64-pc-windows-msvc.exe`.
    pub name: String,
    /// Lower-case hex SHA-256 of the file.
    pub sha256: String,
    /// Size in bytes.
    pub size: u64,
}

/// The signed description of a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Version without the `v`, such as `1.3.0`.
    pub version: String,
    /// Git tag of the release, such as `v1.3.0`.
    pub tag: String,
    /// Installers by platform key (see [`platform_key`]).
    pub assets: BTreeMap<String, Asset>,
}

/// Why an update was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    /// This build has no update key, so it cannot check releases.
    NoKey,
    /// The update key in this build is not a valid Ed25519 public key.
    BadKey,
    /// The signature file is not a base64 Ed25519 signature.
    BadSignatureFile,
    /// The signature does not match the manifest.
    BadSignature,
    /// The manifest is not the expected JSON.
    BadManifest(String),
    /// The manifest's version or tag is malformed or disagree.
    BadVersion,
    /// An asset name could escape the release folder.
    BadAssetName(String),
    /// The download's hash differs from the manifest.
    HashMismatch,
    /// The download's size differs from the manifest.
    SizeMismatch,
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoKey => f.write_str("This build cannot check for updates."),
            Self::BadKey => f.write_str("The update key in this build is broken."),
            Self::BadSignatureFile => f.write_str("The update signature is unreadable."),
            Self::BadSignature => {
                f.write_str("The update is not signed by Renderd. It was not installed.")
            }
            Self::BadManifest(why) => write!(f, "The update description is unreadable: {why}"),
            Self::BadVersion => f.write_str("The update has a bad version number."),
            Self::BadAssetName(name) => write!(f, "The update names a bad file: {name}"),
            Self::HashMismatch => {
                f.write_str("The download is damaged or changed. It was not installed.")
            }
            Self::SizeMismatch => {
                f.write_str("The download has the wrong size. It was not installed.")
            }
        }
    }
}

impl std::error::Error for UpdateError {}

/// Reads the public key from the text of `update-key.pub`.
///
/// The file holds the 32-byte key in base64 on one line. Blank lines and
/// lines that start with `#` are ignored, so an unset key is a file of
/// comments.
///
/// # Errors
/// [`UpdateError::NoKey`] when the file has no key line, and
/// [`UpdateError::BadKey`] when the line is not a 32-byte base64 value.
pub fn parse_public_key(text: &str) -> Result<[u8; 32], UpdateError> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .ok_or(UpdateError::NoKey)?;
    let bytes = base64_decode(line).ok_or(UpdateError::BadKey)?;
    bytes.try_into().map_err(|_| UpdateError::BadKey)
}

/// Checks the manifest's signature and reads it.
///
/// # Errors
/// Any [`UpdateError`] about the key, signature or manifest.
pub fn verify_manifest(
    public_key: &[u8; 32],
    manifest: &[u8],
    signature_file: &[u8],
) -> Result<Manifest, UpdateError> {
    let text = std::str::from_utf8(signature_file).map_err(|_| UpdateError::BadSignatureFile)?;
    let signature = base64_decode(text.trim()).ok_or(UpdateError::BadSignatureFile)?;
    if signature.len() != 64 {
        return Err(UpdateError::BadSignatureFile);
    }
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, public_key)
        .verify(manifest, &signature)
        .map_err(|_| UpdateError::BadSignature)?;

    let parsed: Manifest = serde_json::from_slice(manifest)
        .map_err(|error| UpdateError::BadManifest(error.to_string()))?;
    let version = Version::parse(&parsed.version).ok_or(UpdateError::BadVersion)?;
    if Version::parse(&parsed.tag) != Some(version) || !parsed.tag.starts_with('v') {
        return Err(UpdateError::BadVersion);
    }
    for asset in parsed.assets.values() {
        if !is_plain_file_name(&asset.name) {
            return Err(UpdateError::BadAssetName(asset.name.clone()));
        }
        if asset.sha256.len() != 64 || !asset.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(UpdateError::BadManifest(format!(
                "bad hash for {}",
                asset.name
            )));
        }
    }
    Ok(parsed)
}

/// Whether `name` is one file name with nothing that could leave a folder or
/// change a URL.
fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// What the app should do about a verified manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offer {
    /// This build is the newest, or newer.
    UpToDate,
    /// A newer release exists, with an installer for this platform.
    Install {
        /// The new version.
        version: Version,
        /// Its tag.
        tag: String,
        /// The installer to download.
        asset: Asset,
    },
    /// A newer release exists but has nothing this platform can install by
    /// itself, so the user is sent to the release page.
    Download {
        /// The new version.
        version: Version,
        /// Its tag.
        tag: String,
    },
}

/// Compares a verified manifest with the running version.
///
/// # Errors
/// [`UpdateError::BadVersion`] if either version is malformed.
pub fn offer(manifest: &Manifest, current: &str, platform: &str) -> Result<Offer, UpdateError> {
    let current = Version::parse(current).ok_or(UpdateError::BadVersion)?;
    let latest = Version::parse(&manifest.version).ok_or(UpdateError::BadVersion)?;
    if latest <= current {
        return Ok(Offer::UpToDate);
    }
    let tag = manifest.tag.clone();
    Ok(manifest.assets.get(platform).map_or_else(
        || Offer::Download {
            version: latest,
            tag: tag.clone(),
        },
        |asset| Offer::Install {
            version: latest,
            tag: tag.clone(),
            asset: asset.clone(),
        },
    ))
}

/// Manifest key for this build: `macos-aarch64`, `windows-x86_64` and so on.
#[must_use]
pub fn platform_key() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Platform key for a release file name, or `None` for files the app does
/// not install by itself.
///
/// The release workflow uses this to build the manifest, so the names here
/// must follow the release asset names.
#[must_use]
// Release file names are written in lower case by the release workflow.
#[allow(clippy::case_sensitive_file_extension_comparisons)]
pub fn platform_for_asset(name: &str) -> Option<&'static str> {
    if name.starts_with("renderd-setup-v") && name.ends_with(".exe") {
        if name.contains("x86_64-pc-windows") {
            return Some("windows-x86_64");
        }
        if name.contains("aarch64-pc-windows") {
            return Some("windows-aarch64");
        }
    }
    if name.starts_with("renderd-macos-v") && name.ends_with(".zip") {
        if name.contains("aarch64") {
            return Some("macos-aarch64");
        }
        if name.contains("x86_64") {
            return Some("macos-x86_64");
        }
    }
    None
}

/// Lower-case hex of `bytes`.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
    out
}

/// Streams a download through SHA-256 and counts its bytes.
#[derive(Default)]
pub struct HashCheck {
    hasher: Sha256,
    size: u64,
}

impl HashCheck {
    /// Adds the next piece of the download.
    pub fn update(&mut self, bytes: &[u8]) {
        self.hasher.update(bytes);
        self.size += bytes.len() as u64;
    }

    /// Bytes seen so far.
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.size
    }

    /// Compares the whole download with `asset`.
    ///
    /// # Errors
    /// [`UpdateError::SizeMismatch`] or [`UpdateError::HashMismatch`].
    pub fn finish(self, asset: &Asset) -> Result<(), UpdateError> {
        if self.size != asset.size {
            return Err(UpdateError::SizeMismatch);
        }
        if hex(&self.hasher.finalize()).eq_ignore_ascii_case(&asset.sha256) {
            Ok(())
        } else {
            Err(UpdateError::HashMismatch)
        }
    }
}

/// Decodes standard base64 with padding. Returns `None` on any bad input.
#[must_use]
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        Some(u32::from(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        }))
    }
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let chunks = bytes.len() / 4;
    for (index, chunk) in bytes.chunks(4).enumerate() {
        let last = index + 1 == chunks;
        let pad = chunk.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return None;
        }
        let mut n = 0u32;
        for &c in &chunk[..4 - pad] {
            n = (n << 6) | value(c)?;
        }
        for _ in 0..pad {
            n <<= 6;
        }
        let [_, a, b, c] = n.to_be_bytes();
        out.push(a);
        if pad < 2 {
            out.push(b);
        }
        if pad < 1 {
            out.push(c);
        }
    }
    Some(out)
}

/// Encodes bytes as standard base64 with padding.
#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(TABLE[(n >> (18 - 6 * i)) as usize & 63]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::json;

    fn key_pair() -> Ed25519KeyPair {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
    }

    fn public(pair: &Ed25519KeyPair) -> [u8; 32] {
        pair.public_key().as_ref().try_into().unwrap()
    }

    fn manifest_json(version: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "version": version,
            "tag": format!("v{version}"),
            "assets": {
                "windows-x86_64": {
                    "name": format!("renderd-setup-v{version}-x86_64-pc-windows-msvc.exe"),
                    "sha256": "ab".repeat(32),
                    "size": 10
                }
            }
        }))
        .unwrap()
    }

    fn sign(pair: &Ed25519KeyPair, bytes: &[u8]) -> Vec<u8> {
        base64_encode(pair.sign(bytes).as_ref()).into_bytes()
    }

    #[test]
    fn base64_round_trips() {
        for len in 0u8..40 {
            let data: Vec<u8> = (0..len)
                .map(|n: u8| n.wrapping_mul(37).wrapping_add(11))
                .collect();
            let text = base64_encode(&data);
            if len == 0 {
                assert_eq!(text, "");
            } else {
                assert_eq!(base64_decode(&text).unwrap(), data);
            }
        }
        assert!(base64_decode("ab=c").is_none());
        assert!(base64_decode("abc").is_none());
        assert!(base64_decode("a===").is_none());
    }

    #[test]
    fn versions_parse_and_order() {
        let v = Version::parse("v1.2.10").unwrap();
        assert_eq!(v.to_string(), "1.2.10");
        assert!(Version::parse("1.3.0").unwrap() > v);
        assert!(Version::parse("1.2").is_none());
        assert!(Version::parse("1.2.3.4").is_none());
        assert!(Version::parse("1.2.3-rc.1").is_none());
        assert!(Version::parse("1.+2.3").is_none());
    }

    #[test]
    fn the_key_file_may_be_comments_only() {
        assert_eq!(
            parse_public_key("# no key yet\n\n"),
            Err(UpdateError::NoKey)
        );
        assert_eq!(parse_public_key("abcd"), Err(UpdateError::BadKey));
        let pair = key_pair();
        let text = format!("# Renderd update key\n{}\n", base64_encode(&public(&pair)));
        assert_eq!(parse_public_key(&text).unwrap(), public(&pair));
    }

    #[test]
    fn a_signed_manifest_is_accepted() {
        let pair = key_pair();
        let json = manifest_json("1.3.0");
        let manifest = verify_manifest(&public(&pair), &json, &sign(&pair, &json)).unwrap();
        assert_eq!(manifest.tag, "v1.3.0");
    }

    #[test]
    fn a_changed_manifest_is_refused() {
        let pair = key_pair();
        let json = manifest_json("1.3.0");
        let signature = sign(&pair, &json);
        let other = manifest_json("9.9.9");
        assert_eq!(
            verify_manifest(&public(&pair), &other, &signature),
            Err(UpdateError::BadSignature)
        );
    }

    #[test]
    fn another_key_is_refused() {
        let pair = key_pair();
        let json = manifest_json("1.3.0");
        assert_eq!(
            verify_manifest(&public(&key_pair()), &json, &sign(&pair, &json)),
            Err(UpdateError::BadSignature)
        );
    }

    #[test]
    fn a_path_in_an_asset_name_is_refused_even_when_signed() {
        let pair = key_pair();
        let json = br#"{"version":"1.3.0","tag":"v1.3.0","assets":{"windows-x86_64":{"name":"../evil.exe","sha256":"00000000000000000000000000000000000000000000000000000000000000aa","size":1}}}"#;
        assert!(matches!(
            verify_manifest(&public(&pair), json, &sign(&pair, json)),
            Err(UpdateError::BadAssetName(_))
        ));
    }

    #[test]
    fn a_tag_that_disagrees_with_the_version_is_refused() {
        let pair = key_pair();
        let json = br#"{"version":"1.3.0","tag":"v1.4.0","assets":{}}"#;
        assert_eq!(
            verify_manifest(&public(&pair), json, &sign(&pair, json)),
            Err(UpdateError::BadVersion)
        );
    }

    #[test]
    fn offers_follow_the_version_and_platform() {
        let pair = key_pair();
        let json = manifest_json("1.3.0");
        let manifest = verify_manifest(&public(&pair), &json, &sign(&pair, &json)).unwrap();
        assert_eq!(
            offer(&manifest, "1.3.0", "windows-x86_64"),
            Ok(Offer::UpToDate)
        );
        assert_eq!(
            offer(&manifest, "1.4.0", "windows-x86_64"),
            Ok(Offer::UpToDate)
        );
        assert!(matches!(
            offer(&manifest, "1.2.0", "windows-x86_64"),
            Ok(Offer::Install { .. })
        ));
        assert!(matches!(
            offer(&manifest, "1.2.0", "linux-x86_64"),
            Ok(Offer::Download { .. })
        ));
    }

    #[test]
    fn release_files_map_to_platforms() {
        assert_eq!(
            platform_for_asset("renderd-setup-v1.3.0-x86_64-pc-windows-msvc.exe"),
            Some("windows-x86_64")
        );
        assert_eq!(
            platform_for_asset("renderd-setup-v1.3.0-aarch64-pc-windows-msvc.exe"),
            Some("windows-aarch64")
        );
        assert_eq!(
            platform_for_asset("renderd-macos-v1.3.0-aarch64.zip"),
            Some("macos-aarch64")
        );
        assert_eq!(
            platform_for_asset("renderd-windows-v1.3.0-x86_64.zip"),
            None
        );
        assert_eq!(platform_for_asset("SHA256SUMS.txt"), None);
    }

    #[test]
    fn hash_check_compares_size_and_digest() {
        let data = b"renderd";
        let digest = hex(&Sha256::digest(data));
        let asset = Asset {
            name: "x.exe".into(),
            sha256: digest,
            size: data.len() as u64,
        };
        let mut check = HashCheck::default();
        check.update(&data[..3]);
        check.update(&data[3..]);
        assert_eq!(check.finish(&asset), Ok(()));

        let mut short = HashCheck::default();
        short.update(&data[..3]);
        assert_eq!(short.finish(&asset), Err(UpdateError::SizeMismatch));

        let mut wrong = HashCheck::default();
        wrong.update(b"renderD");
        assert_eq!(wrong.finish(&asset), Err(UpdateError::HashMismatch));
    }
}
