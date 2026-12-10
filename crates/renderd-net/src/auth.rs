//! Optional viewer authentication on control stream 0 (#139).
//!
//! When the host requires auth it answers a viewer's `SessionHello` with an
//! [`AuthChallenge`] instead of a `SessionConfig`. A paired viewer answers
//! with an [`AuthProof`], and the host answers with its own [`AuthProof`] so
//! the viewer knows it did not reach an impostor (a relay or rendezvous
//! server cannot make one). An unpaired viewer runs the PIN pairing:
//! [`PairStart`], [`PairReply`], [`PairFinish`]. See
//! [`renderd_crypto::auth`] for the cryptography.
//!
//! The two sides are written against small backend traits, so the same code
//! runs in the host and viewer binaries and in tests over in-memory streams.

use renderd_crypto::auth::{
    connection_proof, host_connection_proof, verify_connection_proof,
    verify_host_connection_proof, Binding, PairingExchange, EXPORTER_LABEL, EXPORTER_LEN,
};
use renderd_proto::generated::renderd::{
    envelope::Payload, error::Code, AuthChallenge, AuthProof, Envelope, Error as ProtoErrorMsg,
    PairFinish, PairReply, PairStart,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

use crate::error::NetError;
use crate::framing::{recv_control, send_control};

/// Exports the keying material that binds authentication to this connection.
///
/// # Errors
/// [`NetError::Tls`] if the TLS session cannot export keying material.
pub fn connection_exporter(conn: &quinn::Connection) -> Result<[u8; EXPORTER_LEN], NetError> {
    let mut out = [0u8; EXPORTER_LEN];
    conn.export_keying_material(&mut out, EXPORTER_LABEL, b"")
        .map_err(|e| NetError::Tls(format!("TLS keying material export failed: {e:?}")))?;
    Ok(out)
}

/// Why a host refused to start a pairing attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinRefusal {
    /// Too many failed attempts; try again after this many seconds.
    LockedOut(u64),
    /// No PIN is active (or it expired). The host now shows a new one.
    NoPin,
    /// Any other failure, with a message for the log.
    Other(String),
}

/// What the host side needs from the host application.
pub trait HostAuthBackend: Send + Sync {
    /// The stored pair token for `viewer_id`, or `None` if it is not paired.
    ///
    /// # Errors
    /// A message if the credential store cannot be read.
    fn pair_token(&self, viewer_id: Uuid) -> Result<Option<Vec<u8>>, String>;

    /// Makes sure a PIN is active and shown to the user on the host.
    ///
    /// # Errors
    /// A message if no PIN can be generated.
    fn show_pin(&self) -> Result<(), String>;

    /// Starts one pairing attempt and returns the PIN to run it with.
    ///
    /// # Errors
    /// A [`PinRefusal`] when no attempt may start now.
    fn begin_attempt(&self) -> Result<String, PinRefusal>;

    /// Records a confirmed pairing and stores its token.
    ///
    /// # Errors
    /// A message if the token cannot be stored.
    fn finish_attempt(&self, viewer_id: Uuid, pair_token: Vec<u8>) -> Result<(), String>;
}

/// What the viewer side needs from the viewer application.
pub trait ViewerAuthBackend: Send + Sync {
    /// The stored pair token for `host_id`, if this viewer paired with it.
    fn pair_token(&self, host_id: Uuid) -> Option<Vec<u8>>;

    /// The PIN the user gave for pairing, if any.
    fn pin(&self) -> Option<String>;

    /// Stores the pair token from a confirmed pairing with `host_id`.
    ///
    /// # Errors
    /// A message if the token cannot be stored.
    fn save_pair_token(&self, host_id: Uuid, pair_token: Vec<u8>) -> Result<(), String>;
}

/// Why authentication failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthFailure {
    /// The host needs a PIN and the viewer has none.
    #[error(
        "this host needs a PIN: start the viewer with --pin and the 6-digit PIN shown on the host"
    )]
    PinNeeded,
    /// The PIN did not match, or the connection is relayed.
    #[error("pairing failed: the PIN is wrong or has expired")]
    PairingFailed,
    /// The viewer is not paired, or its proof is wrong.
    #[error("the host refused this viewer: it is not paired")]
    Unauthorized,
    /// The peer did not prove it holds the pair token: it is not the host
    /// this viewer paired with.
    #[error("the peer could not prove it is the paired host; the connection may be intercepted")]
    HostNotVerified,
    /// Too many failed attempts.
    #[error("too many wrong PINs: try again in {0} s")]
    LockedOut(u64),
    /// The peer sent a message this exchange does not allow.
    #[error("unexpected message during authentication: {0}")]
    Protocol(String),
    /// The peer reported an error.
    #[error("the peer refused authentication: {0}")]
    Refused(String),
    /// Transport or storage failure.
    #[error("authentication I/O failed: {0}")]
    Io(String),
}

impl From<NetError> for AuthFailure {
    fn from(e: NetError) -> Self {
        Self::Io(e.to_string())
    }
}

async fn send<W: AsyncWriteExt + Unpin>(w: &mut W, payload: Payload) -> Result<(), AuthFailure> {
    send_control(
        w,
        &Envelope {
            payload: Some(payload),
        },
    )
    .await
    .map_err(AuthFailure::from)
}

/// Sends an `Error` envelope, ignoring send failures (the peer may be gone).
async fn send_error<W: AsyncWriteExt + Unpin>(w: &mut W, code: Code, message: &str) {
    let _ = send(
        w,
        Payload::Error(ProtoErrorMsg {
            code: code as i32,
            message: message.to_string(),
        }),
    )
    .await;
}

async fn recv<R: AsyncReadExt + Unpin>(r: &mut R) -> Result<Payload, AuthFailure> {
    let env = recv_control(r).await?;
    match env.payload {
        Some(Payload::Error(e)) => Err(AuthFailure::Refused(format!(
            "{}: {}",
            Code::try_from(e.code).map_or("UNKNOWN", |c| c.as_str_name()),
            e.message
        ))),
        Some(p) => Ok(p),
        None => Err(AuthFailure::Protocol("empty envelope".to_string())),
    }
}

fn kind(p: &Payload) -> String {
    format!("{:?}", std::mem::discriminant(p))
}

/// Host side: authenticates the viewer that sent `SessionHello`.
///
/// On success the caller sends `SessionConfig`. On failure an `Error` has
/// already been sent and the caller closes the connection.
///
/// # Errors
/// An [`AuthFailure`] that says why the viewer was refused.
pub async fn authenticate_viewer<R, W>(
    recv_stream: &mut R,
    send_stream: &mut W,
    binding: Binding,
    backend: &dyn HostAuthBackend,
) -> Result<(), AuthFailure>
where
    R: AsyncReadExt + Unpin,
    W: AsyncWriteExt + Unpin,
{
    let token = match backend.pair_token(binding.viewer_id) {
        Ok(t) => t,
        Err(e) => {
            send_error(send_stream, Code::AuthFailed, "host credential store error").await;
            return Err(AuthFailure::Io(e));
        }
    };
    let pin_required = token.is_none();
    if pin_required {
        if let Err(e) = backend.show_pin() {
            send_error(send_stream, Code::PairingFailed, "host cannot make a PIN").await;
            return Err(AuthFailure::Io(e));
        }
    }
    send(
        send_stream,
        Payload::AuthChallenge(AuthChallenge {
            host_id: binding.host_id.to_string(),
            pin_required,
        }),
    )
    .await?;

    let reply = match recv(recv_stream).await {
        Ok(reply) => reply,
        Err(e) => {
            // A viewer that refuses has no token for this host and no PIN,
            // for example after losing its credential store. Show a PIN even
            // if the host still holds a token for it, so it can pair again.
            if matches!(e, AuthFailure::Refused(_)) {
                let _ = backend.show_pin();
            }
            return Err(e);
        }
    };
    match reply {
        Payload::AuthProof(AuthProof { proof }) => {
            if let Some(token) =
                token.filter(|t| verify_connection_proof(t, &binding, &proof))
            {
                let proof = host_connection_proof(&token, &binding).to_vec();
                send(send_stream, Payload::AuthProof(AuthProof { proof })).await
            } else {
                send_error(send_stream, Code::AuthFailed, "viewer is not paired").await;
                Err(AuthFailure::Unauthorized)
            }
        }
        Payload::PairStart(PairStart { spake_message }) => {
            host_pairing(recv_stream, send_stream, binding, backend, &spake_message).await
        }
        other => {
            send_error(send_stream, Code::AuthFailed, "expected authentication").await;
            Err(AuthFailure::Protocol(kind(&other)))
        }
    }
}

async fn host_pairing<R, W>(
    recv_stream: &mut R,
    send_stream: &mut W,
    binding: Binding,
    backend: &dyn HostAuthBackend,
    viewer_message: &[u8],
) -> Result<(), AuthFailure>
where
    R: AsyncReadExt + Unpin,
    W: AsyncWriteExt + Unpin,
{
    let pin = match backend.begin_attempt() {
        Ok(pin) => pin,
        Err(PinRefusal::LockedOut(secs)) => {
            let msg = format!("too many wrong PINs; try again in {secs} s");
            send_error(send_stream, Code::RateLimited, &msg).await;
            return Err(AuthFailure::LockedOut(secs));
        }
        Err(PinRefusal::NoPin) => {
            let _ = backend.show_pin();
            send_error(
                send_stream,
                Code::PairingFailed,
                "the PIN expired; enter the new PIN shown on the host",
            )
            .await;
            return Err(AuthFailure::PairingFailed);
        }
        Err(PinRefusal::Other(e)) => {
            send_error(send_stream, Code::PairingFailed, "host cannot pair now").await;
            return Err(AuthFailure::Io(e));
        }
    };

    let (exchange, host_message) = PairingExchange::start(&pin, binding);
    let Ok(key) = exchange.finish(viewer_message) else {
        send_error(
            send_stream,
            Code::PairingFailed,
            "malformed pairing message",
        )
        .await;
        return Err(AuthFailure::Protocol("malformed PairStart".to_string()));
    };
    send(
        send_stream,
        Payload::PairReply(PairReply {
            spake_message: host_message,
            confirmation: key.host_confirmation().to_vec(),
        }),
    )
    .await?;

    match recv(recv_stream).await? {
        Payload::PairFinish(PairFinish { confirmation }) => {
            if key.verify_viewer(&confirmation).is_err() {
                send_error(send_stream, Code::PairingFailed, "wrong PIN").await;
                return Err(AuthFailure::PairingFailed);
            }
        }
        other => {
            send_error(send_stream, Code::PairingFailed, "expected PairFinish").await;
            return Err(AuthFailure::Protocol(kind(&other)));
        }
    }

    if let Err(e) = backend.finish_attempt(binding.viewer_id, key.pair_token().0.to_vec()) {
        send_error(
            send_stream,
            Code::PairingFailed,
            "host cannot store the pairing",
        )
        .await;
        return Err(AuthFailure::Io(e));
    }
    Ok(())
}

/// Viewer side: answers the host's [`AuthChallenge`].
///
/// On success the host sends `SessionConfig` next.
///
/// # Errors
/// An [`AuthFailure`] that says why authentication failed.
pub async fn answer_challenge<R, W>(
    recv_stream: &mut R,
    send_stream: &mut W,
    challenge: &AuthChallenge,
    viewer_id: Uuid,
    exporter: [u8; EXPORTER_LEN],
    backend: &dyn ViewerAuthBackend,
) -> Result<(), AuthFailure>
where
    R: AsyncReadExt + Unpin,
    W: AsyncWriteExt + Unpin,
{
    let host_id = Uuid::parse_str(&challenge.host_id)
        .map_err(|_| AuthFailure::Protocol("AuthChallenge host_id is not a UUID".to_string()))?;
    let binding = Binding {
        host_id,
        viewer_id,
        exporter,
    };

    if !challenge.pin_required {
        if let Some(token) = backend.pair_token(host_id) {
            let proof = connection_proof(&token, &binding).to_vec();
            send(send_stream, Payload::AuthProof(AuthProof { proof })).await?;
            // Only the real host holds the token. Without this check anyone
            // on the path could pose as the host and receive this viewer's
            // input, clipboard and files.
            return match recv(recv_stream).await? {
                Payload::AuthProof(AuthProof { proof })
                    if verify_host_connection_proof(&token, &binding, &proof) =>
                {
                    Ok(())
                }
                Payload::AuthProof(_) => Err(AuthFailure::HostNotVerified),
                other => Err(AuthFailure::Protocol(kind(&other))),
            };
        }
    }

    let Some(pin) = backend.pin() else {
        send_error(send_stream, Code::PairingFailed, "viewer has no PIN").await;
        return Err(AuthFailure::PinNeeded);
    };
    let (exchange, viewer_message) = PairingExchange::start(pin.trim(), binding);
    send(
        send_stream,
        Payload::PairStart(PairStart {
            spake_message: viewer_message,
        }),
    )
    .await?;

    let reply = match recv(recv_stream).await {
        Ok(Payload::PairReply(r)) => r,
        Ok(other) => return Err(AuthFailure::Protocol(kind(&other))),
        Err(e) => return Err(e),
    };
    let key = exchange
        .finish(&reply.spake_message)
        .map_err(|_| AuthFailure::Protocol("malformed PairReply".to_string()))?;
    if key.verify_host(&reply.confirmation).is_err() {
        send_error(send_stream, Code::PairingFailed, "wrong PIN").await;
        return Err(AuthFailure::PairingFailed);
    }
    send(
        send_stream,
        Payload::PairFinish(PairFinish {
            confirmation: key.viewer_confirmation().to_vec(),
        }),
    )
    .await?;
    backend
        .save_pair_token(host_id, key.pair_token().0.to_vec())
        .map_err(AuthFailure::Io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tokio::io::{duplex, split};

    #[derive(Default)]
    struct Host {
        pin: Mutex<Option<String>>,
        tokens: Mutex<HashMap<Uuid, Vec<u8>>>,
        attempts: Mutex<u32>,
        shown: Mutex<u32>,
    }

    impl HostAuthBackend for Host {
        fn pair_token(&self, viewer_id: Uuid) -> Result<Option<Vec<u8>>, String> {
            Ok(self.tokens.lock().unwrap().get(&viewer_id).cloned())
        }
        fn show_pin(&self) -> Result<(), String> {
            *self.shown.lock().unwrap() += 1;
            self.pin.lock().unwrap().get_or_insert("424242".to_string());
            Ok(())
        }
        fn begin_attempt(&self) -> Result<String, PinRefusal> {
            {
                let mut attempts = self.attempts.lock().unwrap();
                if *attempts >= 5 {
                    return Err(PinRefusal::LockedOut(30));
                }
                *attempts += 1;
            }
            self.pin.lock().unwrap().clone().ok_or(PinRefusal::NoPin)
        }
        fn finish_attempt(&self, viewer_id: Uuid, pair_token: Vec<u8>) -> Result<(), String> {
            *self.attempts.lock().unwrap() = 0;
            *self.pin.lock().unwrap() = None;
            self.tokens.lock().unwrap().insert(viewer_id, pair_token);
            Ok(())
        }
    }

    #[derive(Default)]
    struct Viewer {
        pin: Option<String>,
        tokens: Mutex<HashMap<Uuid, Vec<u8>>>,
    }

    impl ViewerAuthBackend for Viewer {
        fn pair_token(&self, host_id: Uuid) -> Option<Vec<u8>> {
            self.tokens.lock().unwrap().get(&host_id).cloned()
        }
        fn pin(&self) -> Option<String> {
            self.pin.clone()
        }
        fn save_pair_token(&self, host_id: Uuid, pair_token: Vec<u8>) -> Result<(), String> {
            self.tokens.lock().unwrap().insert(host_id, pair_token);
            Ok(())
        }
    }

    const HOST: Uuid = Uuid::from_u128(0x11);
    const VIEWER: Uuid = Uuid::from_u128(0x22);

    /// Runs one connection: the host challenges, the viewer answers.
    async fn connect(
        host: &Host,
        viewer: &Viewer,
        host_exporter: u8,
        viewer_exporter: u8,
    ) -> (Result<(), AuthFailure>, Result<(), AuthFailure>) {
        let (h, v) = duplex(64 * 1024);
        let (mut h_r, mut h_w) = split(h);
        let (mut v_r, mut v_w) = split(v);
        let binding = Binding {
            host_id: HOST,
            viewer_id: VIEWER,
            exporter: [host_exporter; EXPORTER_LEN],
        };
        let host_side = authenticate_viewer(&mut h_r, &mut h_w, binding, host);
        let viewer_side = async {
            let Payload::AuthChallenge(ch) = recv(&mut v_r).await? else {
                return Err(AuthFailure::Protocol("no challenge".to_string()));
            };
            let r = answer_challenge(
                &mut v_r,
                &mut v_w,
                &ch,
                VIEWER,
                [viewer_exporter; EXPORTER_LEN],
                viewer,
            )
            .await;
            drop(v_w);
            r
        };
        tokio::join!(host_side, viewer_side)
    }

    #[tokio::test]
    async fn test_unpaired_viewer_without_pin_is_refused() {
        let host = Host::default();
        let viewer = Viewer::default();
        let (h, v) = connect(&host, &viewer, 1, 1).await;
        assert!(h.is_err());
        assert_eq!(v, Err(AuthFailure::PinNeeded));
        assert!(*host.shown.lock().unwrap() >= 1, "host shows the PIN");
        assert!(host.tokens.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_pin_pairing_then_proof_on_reconnect() {
        let host = Host::default();
        host.show_pin().unwrap();
        let viewer = Viewer {
            pin: Some("424242".to_string()),
            ..Viewer::default()
        };
        let (h, v) = connect(&host, &viewer, 1, 1).await;
        assert_eq!((h, v), (Ok(()), Ok(())));
        assert_eq!(
            host.tokens.lock().unwrap().get(&VIEWER),
            viewer.tokens.lock().unwrap().get(&HOST)
        );

        // Second connection, new TLS session: proof, no PIN.
        let viewer2 = Viewer {
            pin: None,
            tokens: Mutex::new(viewer.tokens.lock().unwrap().clone()),
        };
        let (h, v) = connect(&host, &viewer2, 2, 2).await;
        assert_eq!((h, v), (Ok(()), Ok(())));
    }

    #[tokio::test]
    async fn test_wrong_pin_is_refused_and_counted() {
        let host = Host::default();
        host.show_pin().unwrap();
        let viewer = Viewer {
            pin: Some("000000".to_string()),
            ..Viewer::default()
        };
        let (h, v) = connect(&host, &viewer, 1, 1).await;
        assert!(h.is_err());
        assert_eq!(v, Err(AuthFailure::PairingFailed));
        assert_eq!(*host.attempts.lock().unwrap(), 1);
        assert!(host.tokens.lock().unwrap().is_empty());
        assert!(viewer.tokens.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_relayed_connection_cannot_pair_even_with_the_pin() {
        let host = Host::default();
        host.show_pin().unwrap();
        let viewer = Viewer {
            pin: Some("424242".to_string()),
            ..Viewer::default()
        };
        let (h, v) = connect(&host, &viewer, 1, 9).await;
        assert!(h.is_err());
        assert_eq!(v, Err(AuthFailure::PairingFailed));
        assert!(host.tokens.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_forged_or_stale_proof_is_refused() {
        let host = Host::default();
        host.tokens.lock().unwrap().insert(VIEWER, vec![1; 32]);
        let viewer = Viewer::default();
        viewer.tokens.lock().unwrap().insert(HOST, vec![2; 32]);
        let (h, v) = connect(&host, &viewer, 1, 1).await;
        assert_eq!(h, Err(AuthFailure::Unauthorized));
        assert!(matches!(v, Err(AuthFailure::Refused(m)) if m.starts_with("AUTH_FAILED")));
    }

    #[tokio::test]
    async fn test_viewer_refuses_a_host_that_cannot_prove_the_token() {
        // An impostor (say a relay terminating TLS itself) knows the host id
        // and says no PIN is needed. It cannot answer with a host proof, and
        // echoing the viewer's own proof back does not pass either.
        let viewer = Viewer::default();
        viewer.tokens.lock().unwrap().insert(HOST, vec![2; 32]);
        let (i, v) = duplex(64 * 1024);
        let (mut i_r, mut i_w) = split(i);
        let (mut v_r, mut v_w) = split(v);
        let impostor = async {
            let Ok(Payload::AuthProof(AuthProof { proof })) = recv(&mut i_r).await else {
                panic!("viewer sent no proof");
            };
            send(&mut i_w, Payload::AuthProof(AuthProof { proof }))
                .await
                .unwrap();
        };
        let challenge = AuthChallenge {
            host_id: HOST.to_string(),
            pin_required: false,
        };
        let viewer_side = answer_challenge(
            &mut v_r,
            &mut v_w,
            &challenge,
            VIEWER,
            [1; EXPORTER_LEN],
            &viewer,
        );
        let ((), v) = tokio::join!(impostor, viewer_side);
        assert_eq!(v, Err(AuthFailure::HostNotVerified));
    }

    #[tokio::test]
    async fn test_lockout_after_five_attempts() {
        let host = Host::default();
        host.show_pin().unwrap();
        let viewer = Viewer {
            pin: Some("000000".to_string()),
            ..Viewer::default()
        };
        for _ in 0..5 {
            let (h, _) = connect(&host, &viewer, 1, 1).await;
            assert!(h.is_err());
        }
        let right = Viewer {
            pin: Some("424242".to_string()),
            ..Viewer::default()
        };
        let (h, v) = connect(&host, &right, 1, 1).await;
        assert_eq!(h, Err(AuthFailure::LockedOut(30)));
        assert!(matches!(v, Err(AuthFailure::Refused(m)) if m.starts_with("RATE_LIMITED")));
    }

    /// A viewer that lost its token, talking to a host that still has one,
    /// gets a PIN shown on the host and can pair again with it.
    #[tokio::test]
    async fn test_viewer_that_lost_its_token_can_pair_again() {
        let host = Host::default();
        host.tokens.lock().unwrap().insert(VIEWER, vec![1; 32]);
        let (h, v) = connect(&host, &Viewer::default(), 1, 1).await;
        assert!(h.is_err());
        assert_eq!(v, Err(AuthFailure::PinNeeded));
        assert_eq!(*host.shown.lock().unwrap(), 1, "host shows a PIN");

        let viewer = Viewer {
            pin: Some("424242".to_string()),
            ..Viewer::default()
        };
        // The host still says no PIN is needed, so the viewer must offer
        // the PIN on its own when it has no token.
        let (h, v) = connect(&host, &viewer, 2, 2).await;
        assert_eq!((h, v), (Ok(()), Ok(())));
        assert_eq!(
            host.tokens.lock().unwrap().get(&VIEWER),
            viewer.tokens.lock().unwrap().get(&HOST)
        );
    }
}
