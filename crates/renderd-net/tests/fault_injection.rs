//! Network fault injection over real QUIC (#133).
//!
//! A UDP proxy sits between a QUIC client and server on loopback and impairs
//! both directions: random loss, delay with jitter, and a bandwidth cap with
//! a short drop-tail queue, like `netem` would. The server streams fragmented
//! frames as datagrams at 60 fps, at about 12 Mbps, and echoes pings on a
//! reliable stream, the way the control stream carries reports.
//!
//! Under each condition the connection must stay up, the control stream must
//! keep answering (no deadlock), and once the impairment is lifted video must
//! flow again at close to the full frame rate.
//!
//! The video does not adapt its bitrate here (the ABR engine has its own
//! closed-loop tests), so under the 10 Mbps cap few 12 Mbps frames complete.
//! The sender skips a frame while the last one still waits to leave, as the
//! host does, so the control stream is not starved behind it.
//!
//! `RENDERD_FAULT_SECS` sets how long each impairment lasts (default 3 s).
//! Set it to 900 for the 15-minute run the issue asks for.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use renderd_frame::{FragmentHeader, FLAG_FIRST_FRAG, FLAG_LAST_FRAG, HEADER_SIZE};
use renderd_net::{
    ClientTlsConfig, FragmentBurst, NetError, QuicClient, QuicServer, ServerTlsConfig,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::UdpSocket;

/// What the proxy does to each packet.
#[derive(Debug, Clone, Copy, Default)]
struct Impairment {
    /// Packets dropped, per thousand.
    loss_per_mille: u64,
    /// Fixed one-way delay.
    delay: Duration,
    /// Extra random delay, up to this much.
    jitter: Duration,
    /// Bandwidth cap in kbit/s; 0 is unlimited.
    rate_kbps: u64,
}

/// One direction's bandwidth cap: the time the link is busy until.
struct Pacer {
    busy_until: Instant,
}

impl Pacer {
    /// When a packet of `len` bytes leaves, or `None` when the queue is full.
    fn schedule(&mut self, now: Instant, len: usize, rate_kbps: u64) -> Option<Instant> {
        if rate_kbps == 0 {
            return Some(now);
        }
        let start = self.busy_until.max(now);
        // Drop-tail at 50 ms of queue, like a small router buffer.
        if start.duration_since(now) > Duration::from_millis(50) {
            return None;
        }
        let bits = len as u64 * 8;
        self.busy_until = start + Duration::from_micros(bits * 1_000 / rate_kbps);
        Some(self.busy_until)
    }
}

/// Deterministic xorshift shared by the proxy tasks.
struct Rng(AtomicU64);

impl Rng {
    fn next(&self) -> u64 {
        let mut x = self.0.load(Ordering::Relaxed);
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0.store(x, Ordering::Relaxed);
        x
    }
}

struct Proxy {
    addr: SocketAddr,
    impairment: Arc<Mutex<Impairment>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Proxy {
    async fn start(server: SocketAddr) -> Self {
        let front = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let back = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        back.connect(server).await.unwrap();
        let addr = front.local_addr().unwrap();
        let impairment = Arc::new(Mutex::new(Impairment::default()));
        let client: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));
        let rng = Arc::new(Rng(AtomicU64::new(0x00c0_ffee_1234_5677)));

        // Client -> server.
        let upstream = {
            let (front, back, imp, client, rng) = (
                Arc::clone(&front),
                Arc::clone(&back),
                Arc::clone(&impairment),
                Arc::clone(&client),
                Arc::clone(&rng),
            );
            tokio::spawn(async move {
                let mut pacer = Pacer {
                    busy_until: Instant::now(),
                };
                let mut buf = vec![0u8; 65_536];
                loop {
                    // A UDP receive error (on Windows, WSAECONNRESET after an
                    // ICMP port-unreachable) is not the end of the link.
                    let Ok((n, from)) = front.recv_from(&mut buf).await else {
                        continue;
                    };
                    *client.lock().unwrap() = Some(from);
                    let packet = Bytes::copy_from_slice(&buf[..n]);
                    let back = Arc::clone(&back);
                    forward(packet, &imp, &rng, &mut pacer, move |p| async move {
                        let _ = back.send(&p).await;
                    });
                }
            })
        };

        // Server -> client.
        let downstream = {
            let (front, back, imp, client, rng) = (
                Arc::clone(&front),
                Arc::clone(&back),
                Arc::clone(&impairment),
                Arc::clone(&client),
                Arc::clone(&rng),
            );
            tokio::spawn(async move {
                let mut pacer = Pacer {
                    busy_until: Instant::now(),
                };
                let mut buf = vec![0u8; 65_536];
                loop {
                    let Ok(n) = back.recv(&mut buf).await else {
                        continue;
                    };
                    let Some(to) = *client.lock().unwrap() else {
                        continue;
                    };
                    let packet = Bytes::copy_from_slice(&buf[..n]);
                    let front = Arc::clone(&front);
                    forward(packet, &imp, &rng, &mut pacer, move |p| async move {
                        let _ = front.send_to(&p, to).await;
                    });
                }
            })
        };

        Self {
            addr,
            impairment,
            tasks: vec![upstream, downstream],
        }
    }

    fn set(&self, impairment: Impairment) {
        *self.impairment.lock().unwrap() = impairment;
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// Applies the current impairment to one packet and sends it when due.
fn forward<F, Fut>(
    packet: Bytes,
    impairment: &Mutex<Impairment>,
    rng: &Rng,
    pacer: &mut Pacer,
    send: F,
) where
    F: FnOnce(Bytes) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let imp = *impairment.lock().unwrap();
    if imp.loss_per_mille > 0 && rng.next() % 1_000 < imp.loss_per_mille {
        return;
    }
    let now = Instant::now();
    let Some(leaves) = pacer.schedule(now, packet.len(), imp.rate_kbps) else {
        return;
    };
    let jitter_us = u64::try_from(imp.jitter.as_micros()).unwrap_or(0);
    let jitter = if jitter_us == 0 {
        Duration::ZERO
    } else {
        Duration::from_micros(rng.next() % jitter_us)
    };
    let due = leaves + imp.delay + jitter;
    if due <= now {
        tokio::spawn(send(packet));
    } else {
        tokio::spawn(async move {
            tokio::time::sleep_until(due.into()).await;
            send(packet).await;
        });
    }
}

/// Bytes per frame: 12 Mbps at 60 fps is 25 KB.
const FRAME_BYTES: usize = 25_000;

/// One frame cut into datagrams of at most `max_datagram` bytes, as the host
/// does: the path MTU can shrink mid-stream (reordering can trip QUIC's
/// black-hole detection), so the size is read again for every frame.
///
/// The last one carries only what is left. `quinn` puts stream data in the room
/// that datagrams leave in a packet, so full ones alone would starve the control
/// stream for as long as frames queue up.
fn frame(frame_id: u64, max_datagram: usize) -> Vec<Bytes> {
    let payload = max_datagram.saturating_sub(HEADER_SIZE).max(64);
    let total = u16::try_from(FRAME_BYTES.div_ceil(payload)).unwrap();
    (0..total)
        .map(|i| {
            let mut flags = 0;
            if i == 0 {
                flags |= FLAG_FIRST_FRAG;
            }
            if i + 1 == total {
                flags |= FLAG_LAST_FRAG;
            }
            let header = FragmentHeader {
                frame_id,
                frag_id: i,
                frag_total: total,
                flags,
                pts_offset_us: 0,
            };
            let left = FRAME_BYTES - usize::from(i) * payload;
            let mut buf = vec![0u8; HEADER_SIZE + left.min(payload)];
            header.encode(&mut buf[..HEADER_SIZE]).unwrap();
            Bytes::from(buf)
        })
        .collect()
}

// A test knob, not app configuration.
#[allow(clippy::disallowed_methods)]
fn impaired_for() -> Duration {
    let secs = std::env::var("RENDERD_FAULT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    Duration::from_secs(secs)
}

/// Counts frames whose every fragment arrived, keyed by when they completed.
#[derive(Default)]
struct Received {
    partial: HashMap<u64, u16>,
    completed: Vec<Instant>,
}

/// One round trip on the control stream; panics if it stalls for 10 s.
async fn ping(
    send: &mut quinn::SendStream,
    recv: &mut quinn::RecvStream,
    seq: &mut u64,
    label: &str,
) -> Duration {
    *seq += 1;
    let n = *seq;
    tokio::time::timeout(Duration::from_secs(10), async {
        let start = Instant::now();
        send.write_all(&n.to_le_bytes()).await.unwrap();
        let mut buf = [0u8; 8];
        recv.read_exact(&mut buf).await.unwrap();
        assert_eq!(u64::from_le_bytes(buf), n, "echo out of order");
        start.elapsed()
    })
    .await
    .unwrap_or_else(|_| panic!("control stream stalled ({label})"))
}

#[allow(clippy::too_many_lines)]
async fn run_fault(impairment: Impairment) {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let cert_der = CertificateDer::from(cert.cert.der().to_vec());
    let key_der = PrivateKeyDer::Pkcs8(cert.key_pair.serialize_der().into());
    let server_tls = ServerTlsConfig::from_cert(vec![cert_der], key_der, None).unwrap();
    let client_tls = ClientTlsConfig::with_insecure_skip_verify().unwrap();

    let server = QuicServer::bind("127.0.0.1:0".parse().unwrap(), server_tls).unwrap();
    let proxy = Proxy::start(server.local_addr().unwrap()).await;
    let client = QuicClient::bind_ephemeral().unwrap();
    let accept = tokio::spawn(async move { server.accept().await.unwrap() });
    let client_conn = client
        .connect(proxy.addr, "localhost", client_tls)
        .await
        .unwrap();
    let server_conn = accept.await.unwrap();

    // Server: echo pings on the first bidirectional stream.
    let echo_conn = server_conn.clone();
    let echo = tokio::spawn(async move {
        let (mut send, mut recv) = echo_conn.accept_bi().await.unwrap();
        let mut buf = [0u8; 8];
        while recv.read_exact(&mut buf).await.is_ok() {
            if send.write_all(&buf).await.is_err() {
                break;
            }
        }
    });

    // Server: 60 fps of fragmented frames until stopped.
    let video_conn = server_conn.clone();
    let sent = Arc::new(AtomicU64::new(0));
    let sent_count = Arc::clone(&sent);
    let video = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_micros(16_667));
        for frame_id in 1.. {
            tick.tick().await;
            let Some(max) = FragmentBurst::max_datagram_size(&video_conn) else {
                break;
            };
            // Like the host, skip a capture while the previous frame still
            // waits to leave, instead of piling frames onto a slow link.
            if FragmentBurst::queued_bytes(&video_conn) > FRAME_BYTES {
                continue;
            }
            match FragmentBurst::send_all(&video_conn, &frame(frame_id, max)) {
                Ok(_) => sent_count.store(frame_id, Ordering::Relaxed),
                // The MTU shrank between reading it and sending: skip the frame.
                Err(NetError::DatagramTooLarge { .. }) => {}
                Err(_) => break,
            }
        }
    });

    // An impaired link is not a silent one.
    let watched = client_conn.clone();
    let watch = tokio::spawn(async move { renderd_net::closed_or_silent(&watched).await });

    // Client: reassemble by counting fragments per frame.
    let received = Arc::new(Mutex::new(Received::default()));
    let rx_conn = client_conn.clone();
    let rx_state = Arc::clone(&received);
    let rx_task = tokio::spawn(async move {
        while let Ok(datagram) = rx_conn.read_datagram().await {
            let Ok(header) = FragmentHeader::decode(&datagram) else {
                continue;
            };
            let mut state = rx_state.lock().unwrap();
            let count = state.partial.entry(header.frame_id).or_insert(0);
            *count += 1;
            if *count == header.frag_total {
                state.partial.remove(&header.frame_id);
                state.completed.push(Instant::now());
            }
            // Forget frames that will never complete.
            if state.partial.len() > 600 {
                let newest = header.frame_id;
                state
                    .partial
                    .retain(|id, _| newest.saturating_sub(*id) < 300);
            }
        }
    });

    let (mut ping_send, mut ping_recv) = client_conn.open_bi().await.unwrap();
    let mut seq = 0u64;

    // Clean warm-up so the path is established.
    tokio::time::sleep(Duration::from_millis(500)).await;
    ping(&mut ping_send, &mut ping_recv, &mut seq, "warm-up").await;

    // Impaired phase: keep pinging, as the viewer keeps sending reports.
    let before_impairment = received.lock().unwrap().completed.len();
    proxy.set(impairment);
    let impaired_until = Instant::now() + impaired_for();
    let mut worst_rtt = Duration::ZERO;
    while Instant::now() < impaired_until {
        worst_rtt = worst_rtt.max(ping(&mut ping_send, &mut ping_recv, &mut seq, "impaired").await);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let impaired_frames = received.lock().unwrap().completed.len() - before_impairment;

    // Clean again: video must come back.
    proxy.set(Impairment::default());
    tokio::time::sleep(Duration::from_secs(1)).await;
    let clean_from = Instant::now();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let clean_rtt = ping(&mut ping_send, &mut ping_recv, &mut seq, "recovered").await;
    let clean_frames = received
        .lock()
        .unwrap()
        .completed
        .iter()
        .filter(|t| **t >= clean_from)
        .count();

    assert!(
        client_conn.close_reason().is_none(),
        "connection closed: {:?}",
        client_conn.close_reason()
    );
    println!(
        "{impairment:?}: {impaired_frames} frames complete under impairment, \
         worst ping {worst_rtt:?}; {clean_frames} frames in 2 s once clean \
         (ping {clean_rtt:?}), {} sent in all",
        sent.load(Ordering::Relaxed)
    );
    // 2 s at 60 fps is 120 frames; allow for the congestion window reopening.
    assert!(
        clean_frames >= 100,
        "only {clean_frames} of ~120 frames arrived after the link cleared"
    );

    assert!(!watch.is_finished(), "taken for a dead link");

    video.abort();
    rx_task.abort();
    echo.abort();
    client_conn.close(0u32.into(), b"done");
}

/// A pulled cable: with no video running, both ends stay up on keep-alives
/// alone, and both notice within 3 s once nothing gets through (#131).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_both_ends_notice_a_dead_link() {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let cert_der = CertificateDer::from(cert.cert.der().to_vec());
    let key_der = PrivateKeyDer::Pkcs8(cert.key_pair.serialize_der().into());
    let server_tls = ServerTlsConfig::from_cert(vec![cert_der], key_der, None).unwrap();
    let client_tls = ClientTlsConfig::with_insecure_skip_verify().unwrap();
    let server = QuicServer::bind("127.0.0.1:0".parse().unwrap(), server_tls).unwrap();
    let proxy = Proxy::start(server.local_addr().unwrap()).await;
    let client = QuicClient::bind_ephemeral().unwrap();
    let accept = tokio::spawn(async move { (server.accept().await.unwrap(), server) });
    let client_conn = client
        .connect(proxy.addr, "localhost", client_tls)
        .await
        .unwrap();
    let (server_conn, _server) = accept.await.unwrap();

    let ends = async {
        tokio::join!(
            renderd_net::closed_or_silent(&client_conn),
            renderd_net::closed_or_silent(&server_conn)
        )
    };
    tokio::pin!(ends);
    let still_up = tokio::time::timeout(Duration::from_secs(5), &mut ends).await;
    assert!(still_up.is_err(), "closed an idle but healthy link");

    proxy.set(Impairment {
        loss_per_mille: 1_000,
        ..Impairment::default()
    });
    let cut = Instant::now();
    tokio::time::timeout(Duration::from_secs(3), &mut ends)
        .await
        .expect("a dead link was not noticed within 3 s");
    println!("dead link noticed after {:?}", cut.elapsed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_survives_5_percent_loss() {
    run_fault(Impairment {
        loss_per_mille: 50,
        delay: Duration::from_millis(1),
        ..Impairment::default()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_survives_15_percent_loss() {
    run_fault(Impairment {
        loss_per_mille: 150,
        delay: Duration::from_millis(1),
        ..Impairment::default()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_survives_50_ms_jitter() {
    run_fault(Impairment {
        delay: Duration::from_millis(5),
        jitter: Duration::from_millis(50),
        ..Impairment::default()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_survives_a_10_mbps_cap() {
    run_fault(Impairment {
        delay: Duration::from_millis(1),
        rate_kbps: 10_000,
        ..Impairment::default()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_survives_everything_at_once() {
    run_fault(Impairment {
        loss_per_mille: 50,
        delay: Duration::from_millis(5),
        jitter: Duration::from_millis(50),
        rate_kbps: 10_000,
    })
    .await;
}
