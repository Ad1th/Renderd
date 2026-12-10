//! File transfer over a real loopback QUIC connection.

use std::sync::Arc;

use rcgen::generate_simple_self_signed;
use renderd_net::file_session::{
    receive_file_streams, refuse_file_streams, send_file_on, TransferIds, FILE_STREAM_OFF,
};
use renderd_net::file_transfer::SendError;
use renderd_net::{ClientTlsConfig, QuicClient, QuicServer, ServerTlsConfig};
use renderd_proto::generated::renderd::{envelope::Payload, Envelope};
use renderd_proto::FileResult;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

/// The next `FileResult` queued for Stream 0.
async fn next_result(control: &mut tokio::sync::mpsc::Receiver<Envelope>) -> FileResult {
    match control.recv().await.unwrap().payload {
        Some(Payload::FileResult(result)) => result,
        other => panic!("expected a FileResult, got {other:?}"),
    }
}

async fn connect() -> (quinn::Connection, quinn::Connection) {
    let cert_gen = generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let cert_der = CertificateDer::from(cert_gen.cert.der().to_vec());
    let key_der = PrivateKeyDer::Pkcs8(cert_gen.key_pair.serialize_der().into());
    let server_tls = ServerTlsConfig::from_cert(vec![cert_der], key_der, None).unwrap();
    let client_tls = ClientTlsConfig::with_insecure_skip_verify().unwrap();

    let server = QuicServer::bind("127.0.0.1:0".parse().unwrap(), server_tls).unwrap();
    let addr = server.local_addr().unwrap();
    let client = QuicClient::bind_ephemeral().unwrap();
    let accept = tokio::spawn(async move { server.accept().await.unwrap() });
    let client_conn = client.connect(addr, "localhost", client_tls).await.unwrap();
    (client_conn, accept.await.unwrap())
}

#[tokio::test]
async fn test_file_crosses_a_quic_connection() {
    let (client, server) = connect().await;
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("big.bin");
    let content: Vec<u8> = (0..1_000_000u32).map(|i| (i % 253) as u8).collect();
    std::fs::write(&src, &content).unwrap();
    let inbox = dir.path().join("inbox");

    let (results_tx, mut results_rx) = tokio::sync::mpsc::channel(8);
    tokio::spawn(receive_file_streams(
        server.clone(),
        Some(inbox.clone()),
        2_000_000,
        results_tx,
    ));

    let ids = Arc::new(TransferIds::new());
    let header = send_file_on(&client, &src, ids.next(), 2_000_000)
        .await
        .unwrap();
    let result = next_result(&mut results_rx).await;
    assert!(result.ok, "{}", result.error);
    assert_eq!(result.transfer_id, header.transfer_id);
    assert_eq!(std::fs::read(inbox.join("big.bin")).unwrap(), content);

    // Over the receiver's limit: refused, with a reason.
    let small_limit = tokio::sync::mpsc::channel(8);
    let (tx, mut rx) = small_limit;
    let (client2, server2) = connect().await;
    tokio::spawn(receive_file_streams(server2, Some(inbox.clone()), 10, tx));
    assert!(send_file_on(&client2, &src, 5, 2_000_000).await.is_err());
    let result = next_result(&mut rx).await;
    assert!(!result.ok);
    assert_eq!(result.transfer_id, 5);
    assert!(result.error.contains("limit"), "{}", result.error);

    client.close(0u32.into(), b"done");
    client2.close(0u32.into(), b"done");
}

#[tokio::test]
async fn test_streams_are_refused_when_files_are_off() {
    let (client, server) = connect().await;
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("a.txt");
    std::fs::write(&src, vec![1u8; 300_000]).unwrap();
    tokio::spawn(refuse_file_streams(server));

    let err = send_file_on(&client, &src, 1, 1 << 20).await.unwrap_err();
    match err {
        SendError::Refused(code) => assert_eq!(code, u64::from(FILE_STREAM_OFF)),
        other => panic!("expected a refusal, got {other}"),
    }
    client.close(0u32.into(), b"done");
}
