//! TLS configuration builders for Renderd server and client transport endpoints.

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{ClientConfig, ServerConfig, SignatureScheme};
use std::sync::Arc;

use crate::error::NetError;

/// ALPN of a Renderd session between a host and a viewer.
pub const SESSION_ALPN: &[u8] = b"renderd-v1";

/// ALPN of a connection to a rendezvous server.
pub const RENDEZVOUS_ALPN: &[u8] = b"renderd-rendezvous-v1";

/// Lower-case hex SHA-256 of a certificate's DER bytes, the form
/// [`ClientTlsConfig::for_rendezvous`] pins.
#[must_use]
pub fn cert_sha256_hex(cert: &CertificateDer<'_>) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;

    Sha256::digest(cert.as_ref())
        .iter()
        .fold(String::with_capacity(64), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

/// Server certificate verifier that accepts one certificate, by the SHA-256
/// of its DER bytes.
#[derive(Debug)]
struct Sha256PinnedServerCertVerifier {
    pin_hex: String,
    supported_algs: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Sha256PinnedServerCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if cert_sha256_hex(end_entity) == self.pin_hex {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.supported_algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.supported_algs.supported_schemes()
    }
}

/// Custom client certificate verifier that validates against a pinned certificate DER.
#[derive(Debug)]
struct PinnedClientCertVerifier {
    pinned_cert: Vec<u8>,
    supported_algs: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl ClientCertVerifier for PinnedClientCertVerifier {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        if end_entity.as_ref() == self.pinned_cert.as_slice() {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.supported_algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.supported_algs.supported_schemes()
    }
}

/// Custom server certificate verifier that validates against a pinned certificate DER.
#[derive(Debug)]
struct PinnedServerCertVerifier {
    pinned_cert: Vec<u8>,
    supported_algs: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedServerCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if end_entity.as_ref() == self.pinned_cert.as_slice() {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.supported_algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.supported_algs.supported_schemes()
    }
}

/// Custom server cert verifier for initial unpinned discovery connections.
#[derive(Debug)]
struct SkipServerCertVerifier {
    supported_algs: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for SkipServerCertVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.supported_algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.supported_algs.supported_schemes()
    }
}

/// Builder for QUIC server TLS configuration.
pub struct ServerTlsConfig;

impl ServerTlsConfig {
    /// Creates a [`ServerConfig`] configured for TLS 1.3 only, using the given server certificate and private key.
    ///
    /// If `client_cert` is provided, mutual TLS (mTLS) is enforced using pinned certificate verification.
    ///
    /// # Errors
    /// Returns [`NetError::Tls`] if TLS configuration fails.
    pub fn from_cert(
        cert_chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
        client_cert: Option<CertificateDer<'static>>,
    ) -> Result<ServerConfig, NetError> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());

        let builder = ServerConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| NetError::Tls(format!("Failed to set TLS 1.3 protocol versions: {e}")))?;

        let builder = if let Some(pinned) = client_cert {
            let verifier = Arc::new(PinnedClientCertVerifier {
                pinned_cert: pinned.as_ref().to_vec(),
                supported_algs: provider.signature_verification_algorithms,
            });
            builder.with_client_cert_verifier(verifier)
        } else {
            builder.with_no_client_auth()
        };

        let mut config = builder
            .with_single_cert(cert_chain, key)
            .map_err(|e| NetError::Tls(format!("Failed to set server certificate: {e}")))?;

        config.alpn_protocols = vec![SESSION_ALPN.to_vec()];
        Ok(config)
    }

    /// Creates a TLS 1.3 [`ServerConfig`] for a rendezvous server, with ALPN
    /// [`RENDEZVOUS_ALPN`] and no client authentication.
    ///
    /// # Errors
    /// Returns [`NetError::Tls`] if TLS configuration fails.
    pub fn for_rendezvous(
        cert_chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
    ) -> Result<ServerConfig, NetError> {
        let mut config = Self::from_cert(cert_chain, key, None)?;
        config.alpn_protocols = vec![RENDEZVOUS_ALPN.to_vec()];
        Ok(config)
    }
}

/// Builder for QUIC client TLS configuration.
pub struct ClientTlsConfig;

impl ClientTlsConfig {
    /// Creates a [`ClientConfig`] configured for TLS 1.3 only, pinned to the given server certificate.
    ///
    /// If `client_cert` and private key are provided, client mutual TLS authentication is included.
    ///
    /// # Errors
    /// Returns [`NetError::Tls`] if TLS configuration fails.
    #[allow(clippy::needless_pass_by_value)]
    pub fn with_pinned_cert(
        client_cert: Option<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)>,
        server_cert: CertificateDer<'static>,
    ) -> Result<ClientConfig, NetError> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());

        let verifier = Arc::new(PinnedServerCertVerifier {
            pinned_cert: server_cert.to_vec(),
            supported_algs: provider.signature_verification_algorithms,
        });

        let builder = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| NetError::Tls(format!("Failed to set TLS 1.3 protocol versions: {e}")))?
            .dangerous()
            .with_custom_certificate_verifier(verifier);

        let mut config = if let Some((certs, key)) = client_cert {
            builder
                .with_client_auth_cert(certs, key)
                .map_err(|e| NetError::Tls(format!("Failed to set client certificate: {e}")))?
        } else {
            builder.with_no_client_auth()
        };

        config.alpn_protocols = vec![SESSION_ALPN.to_vec()];
        Ok(config)
    }

    /// Creates a [`ClientConfig`] configured for TLS 1.3 accepting any server certificate (used for initial pairing/discovery).
    ///
    /// # Errors
    /// Returns [`NetError::Tls`] if TLS configuration fails.
    pub fn with_insecure_skip_verify() -> Result<ClientConfig, NetError> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());

        let verifier = Arc::new(SkipServerCertVerifier {
            supported_algs: provider.signature_verification_algorithms,
        });

        let mut config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| NetError::Tls(format!("Failed to set TLS 1.3 protocol versions: {e}")))?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();

        config.alpn_protocols = vec![SESSION_ALPN.to_vec()];
        Ok(config)
    }

    /// Creates a TLS 1.3 [`ClientConfig`] for a rendezvous server, with ALPN
    /// [`RENDEZVOUS_ALPN`].
    ///
    /// With `pin_sha256_hex`, only a server certificate whose DER bytes have
    /// that SHA-256 (64 hex digits, any case, see [`cert_sha256_hex`]) is
    /// accepted. Without it any certificate is accepted: the rendezvous server
    /// only learns and hands out addresses, and the session itself is
    /// authenticated by PIN pairing.
    ///
    /// # Errors
    /// Returns [`NetError::Tls`] if the pin is not 64 hex digits or TLS
    /// configuration fails.
    pub fn for_rendezvous(pin_sha256_hex: Option<&str>) -> Result<ClientConfig, NetError> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let algs = provider.signature_verification_algorithms;
        let verifier: Arc<dyn ServerCertVerifier> = match pin_sha256_hex {
            Some(pin) => {
                let pin = pin.trim().to_ascii_lowercase();
                if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(NetError::Tls(
                        "rendezvous certificate pin must be 64 hex digits".to_string(),
                    ));
                }
                Arc::new(Sha256PinnedServerCertVerifier {
                    pin_hex: pin,
                    supported_algs: algs,
                })
            }
            None => Arc::new(SkipServerCertVerifier {
                supported_algs: algs,
            }),
        };

        let mut config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| NetError::Tls(format!("Failed to set TLS 1.3 protocol versions: {e}")))?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();

        config.alpn_protocols = vec![RENDEZVOUS_ALPN.to_vec()];
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_server_tls_config_creation() {
        let cert_gen = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let cert_der = CertificateDer::from(cert_gen.cert.der().to_vec());
        let key_der = PrivateKeyDer::Pkcs8(cert_gen.key_pair.serialize_der().into());

        let server_config = ServerTlsConfig::from_cert(vec![cert_der], key_der, None);
        assert!(server_config.is_ok());
    }

    #[test]
    fn test_client_tls_config_creation() {
        let cert_gen = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let cert_der = CertificateDer::from(cert_gen.cert.der().to_vec());

        let client_config = ClientTlsConfig::with_pinned_cert(None, cert_der);
        assert!(client_config.is_ok());

        let insecure_config = ClientTlsConfig::with_insecure_skip_verify();
        assert!(insecure_config.is_ok());
    }

    #[test]
    fn test_rendezvous_configs_use_their_own_alpn() {
        let cert_gen = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let cert_der = CertificateDer::from(cert_gen.cert.der().to_vec());
        let key_der = PrivateKeyDer::Pkcs8(cert_gen.key_pair.serialize_der().into());

        let server = ServerTlsConfig::for_rendezvous(vec![cert_der.clone()], key_der).unwrap();
        assert_eq!(server.alpn_protocols, vec![RENDEZVOUS_ALPN.to_vec()]);

        let pin = cert_sha256_hex(&cert_der).to_ascii_uppercase();
        let client = ClientTlsConfig::for_rendezvous(Some(&pin)).unwrap();
        assert_eq!(client.alpn_protocols, vec![RENDEZVOUS_ALPN.to_vec()]);
        assert!(ClientTlsConfig::for_rendezvous(None).is_ok());
        assert!(ClientTlsConfig::for_rendezvous(Some("abc")).is_err());
    }

    #[test]
    fn test_sha256_pin_accepts_only_the_pinned_cert() {
        let a = rcgen::generate_simple_self_signed(vec!["a".to_string()]).unwrap();
        let b = rcgen::generate_simple_self_signed(vec!["b".to_string()]).unwrap();
        let a_der = CertificateDer::from(a.cert.der().to_vec());
        let b_der = CertificateDer::from(b.cert.der().to_vec());
        let verifier = Sha256PinnedServerCertVerifier {
            pin_hex: cert_sha256_hex(&a_der),
            supported_algs: rustls::crypto::ring::default_provider()
                .signature_verification_algorithms,
        };
        let name = ServerName::try_from("a").unwrap();
        let now = rustls::pki_types::UnixTime::now();
        assert!(verifier
            .verify_server_cert(&a_der, &[], &name, &[], now)
            .is_ok());
        assert!(verifier
            .verify_server_cert(&b_der, &[], &name, &[], now)
            .is_err());
    }
}
