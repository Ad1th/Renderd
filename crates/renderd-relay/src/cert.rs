//! The rendezvous server's TLS certificate.
//!
//! Hosts and viewers pin the certificate by its SHA-256 fingerprint, so it
//! must stay the same across restarts. Either load one from PEM files, or
//! let the server create a self-signed one once and keep it in its state
//! directory.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

/// File name of the generated certificate in the state directory.
pub const CERT_FILE: &str = "cert.pem";

/// File name of the generated private key in the state directory.
pub const KEY_FILE: &str = "key.pem";

/// Subject name of a generated certificate.
const GENERATED_NAME: &str = "renderd-relay";

/// Errors loading or creating the certificate.
#[derive(Debug, thiserror::Error)]
pub enum CertError {
    /// A file could not be read, written or created.
    #[error("{path}: {source}")]
    Io {
        /// The file or directory.
        path: PathBuf,
        /// The I/O error.
        source: io::Error,
    },
    /// A PEM file holds nothing usable.
    #[error("{path}: {message}")]
    Pem {
        /// The file.
        path: PathBuf,
        /// What is wrong.
        message: String,
    },
    /// Only one of the certificate and the key exists in the state directory.
    #[error("{present} exists but {missing} does not; restore it, or remove both to create a new certificate (hosts and viewers must then update their pin)")]
    HalfPresent {
        /// The file that exists.
        present: PathBuf,
        /// The file that is missing.
        missing: PathBuf,
    },
    /// The certificate could not be generated.
    #[error("could not generate a certificate: {0}")]
    Generate(String),
}

/// A certificate chain and its private key.
#[derive(Debug)]
pub struct Identity {
    /// The certificate chain, leaf first.
    pub chain: Vec<CertificateDer<'static>>,
    /// The leaf's private key.
    pub key: PrivateKeyDer<'static>,
    /// Whether this call created the certificate.
    pub created: bool,
}

impl Identity {
    /// Lower-case hex SHA-256 of the leaf certificate, the value hosts and
    /// viewers set as `network.rendezvous_pin_sha256`.
    pub fn pin(&self) -> String {
        self.chain
            .first()
            .map(renderd_net::cert_sha256_hex)
            .unwrap_or_default()
    }
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> CertError + '_ {
    move |source| CertError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// Loads a certificate chain and private key from PEM files.
///
/// # Errors
/// [`CertError`] if a file cannot be read or holds no certificate or key.
pub fn load_pem(cert_path: &Path, key_path: &Path) -> Result<Identity, CertError> {
    let cert_pem = fs::read(cert_path).map_err(io_error(cert_path))?;
    let key_pem = fs::read(key_path).map_err(io_error(key_path))?;
    let chain = CertificateDer::pem_slice_iter(&cert_pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| CertError::Pem {
            path: cert_path.to_path_buf(),
            message: e.to_string(),
        })?;
    if chain.is_empty() {
        return Err(CertError::Pem {
            path: cert_path.to_path_buf(),
            message: "no certificate found".to_string(),
        });
    }
    let key = PrivateKeyDer::from_pem_slice(&key_pem).map_err(|e| CertError::Pem {
        path: key_path.to_path_buf(),
        message: format!("no private key found: {e}"),
    })?;
    Ok(Identity {
        chain,
        key,
        created: false,
    })
}

/// Loads the certificate kept in `state_dir`, or creates a self-signed one
/// there the first time. The key file is readable by the owner only.
///
/// # Errors
/// [`CertError`] if the directory or files cannot be used, or only one of
/// the two files exists.
pub fn load_or_create(state_dir: &Path) -> Result<Identity, CertError> {
    let cert_path = state_dir.join(CERT_FILE);
    let key_path = state_dir.join(KEY_FILE);
    match (cert_path.exists(), key_path.exists()) {
        (true, true) => return load_pem(&cert_path, &key_path),
        (true, false) => {
            return Err(CertError::HalfPresent {
                present: cert_path,
                missing: key_path,
            })
        }
        (false, true) => {
            return Err(CertError::HalfPresent {
                present: key_path,
                missing: cert_path,
            })
        }
        (false, false) => {}
    }

    create_dir_private(state_dir).map_err(io_error(state_dir))?;
    let generated = rcgen::generate_simple_self_signed(vec![GENERATED_NAME.to_string()])
        .map_err(|e| CertError::Generate(e.to_string()))?;
    // The key goes first: a crash between the two writes leaves a key
    // without a certificate, which is reported rather than overwritten.
    write_new(
        &key_path,
        generated.key_pair.serialize_pem().as_bytes(),
        true,
    )
    .map_err(io_error(&key_path))?;
    write_new(&cert_path, generated.cert.pem().as_bytes(), false).map_err(io_error(&cert_path))?;

    Ok(Identity {
        chain: vec![CertificateDer::from(generated.cert.der().to_vec())],
        key: PrivateKeyDer::Pkcs8(generated.key_pair.serialize_der().into()),
        created: true,
    })
}

#[cfg(unix)]
fn create_dir_private(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn create_dir_private(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

/// Writes `bytes` to a file that must not exist yet.
fn write_new(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(if private { 0o600 } else { 0o644 });
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_generated_certificate_is_kept_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let first = load_or_create(&state).unwrap();
        assert!(first.created);
        assert_eq!(first.pin().len(), 64);
        let second = load_or_create(&state).unwrap();
        assert!(!second.created);
        assert_eq!(first.pin(), second.pin());
        // The loaded pair is usable for the rendezvous server.
        renderd_net::ServerTlsConfig::for_rendezvous(second.chain, second.key).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn test_key_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        load_or_create(dir.path()).unwrap();
        let mode = fs::metadata(dir.path().join(KEY_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn test_half_present_state_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        load_or_create(dir.path()).unwrap();
        fs::remove_file(dir.path().join(CERT_FILE)).unwrap();
        assert!(matches!(
            load_or_create(dir.path()),
            Err(CertError::HalfPresent { .. })
        ));
    }

    #[test]
    fn test_load_pem_rejects_empty_files() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.pem");
        fs::write(&empty, b"").unwrap();
        assert!(matches!(
            load_pem(&empty, &empty),
            Err(CertError::Pem { .. })
        ));
    }
}
