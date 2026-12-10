//! Per-frame latency CSV for `--latency-csv` (#134).
//!
//! One row per frame the sender puts on the wire:
//!
//! ```text
//! frame_id,capture_ms,encode_ms,queue_ms,send_unix_us
//! ```
//!
//! - `encode_ms`: from the frame's submission to the encoder until the
//!   encoder hands back its packet, matched by presentation timestamp. On
//!   Linux that includes scaling and colour conversion, which run inside the
//!   encode call.
//! - `queue_ms`: from the encoder's output until the sender starts to
//!   fragment the frame, the wait in the send queue.
//! - `send_unix_us`: the system clock when the sender starts on the frame,
//!   in microseconds since the Unix epoch. `latency-bench merge` subtracts it
//!   from the viewer's arrival time for the transport stage. There is no
//!   clock synchronisation between host and viewer to correct it with, so
//!   that needs the two system clocks in agreement (NTP or PTP).
//! - `capture_ms` is left empty. The macOS capture timestamp is on the
//!   host-time clock, which the host has no safe way to read today, and on
//!   Linux the frame is stamped after it is copied out of `PipeWire`, so the
//!   time the compositor and the copy took is not known. An empty cell is
//!   honest; a near-zero number would not be.
//!
//! Frames that are encoded but never sent (skipped to catch up) get no row.
//! When the option is off nothing here is touched beyond one atomic load per
//! frame.

use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use renderd_clock::csv_log::{self, CsvLog, CsvRow};

/// Frames whose timing is kept while they move through the pipeline. Far
/// more than the encoder ring and the send queue ever hold.
const IN_FLIGHT: usize = 64;

/// One row of the host CSV.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostRow {
    /// Frame id on the wire.
    pub frame_id: u64,
    /// Capture time. Not measured yet (see the module notes).
    pub capture: Option<Duration>,
    /// Submission to the encoder until its output.
    pub encode: Option<Duration>,
    /// Encoder output until the sender starts on the frame.
    pub queue: Option<Duration>,
    /// System clock when the sender starts on the frame, Unix microseconds.
    pub send_unix_us: Option<u64>,
}

impl CsvRow for HostRow {
    const HEADER: &'static str = "frame_id,capture_ms,encode_ms,queue_ms,send_unix_us";

    fn write_row(&self, out: &mut dyn std::io::Write) -> std::io::Result<()> {
        write!(out, "{},", self.frame_id)?;
        csv_log::write_ms(out, self.capture)?;
        out.write_all(b",")?;
        csv_log::write_ms(out, self.encode)?;
        out.write_all(b",")?;
        csv_log::write_ms(out, self.queue)?;
        out.write_all(b",")?;
        csv_log::write_opt(out, self.send_unix_us)
    }
}

/// A frame between encoder output and the sender.
#[derive(Debug, Clone, Copy)]
struct Encoded {
    frame_id: u64,
    encode: Duration,
    output_at: Instant,
}

/// Fixed-size timing tables, so the hot path never allocates.
#[derive(Debug)]
struct Tables {
    /// `(pts_ns, submitted at)`, written round-robin.
    #[cfg(any(target_os = "macos", target_os = "linux", test))]
    submitted: [Option<(i64, Instant)>; IN_FLIGHT],
    #[cfg(any(target_os = "macos", target_os = "linux", test))]
    next_submitted: usize,
    /// Indexed by `frame_id % IN_FLIGHT`.
    encoded: [Option<Encoded>; IN_FLIGHT],
}

/// Per-frame timing for the CSV.
#[derive(Debug)]
pub struct HostLatency {
    log: CsvLog<HostRow>,
    tables: Mutex<Tables>,
}

impl HostLatency {
    /// Timing that writes its rows to `log`.
    #[must_use]
    pub const fn new(log: CsvLog<HostRow>) -> Self {
        Self {
            log,
            tables: Mutex::new(Tables {
                #[cfg(any(target_os = "macos", target_os = "linux", test))]
                submitted: [None; IN_FLIGHT],
                #[cfg(any(target_os = "macos", target_os = "linux", test))]
                next_submitted: 0,
                encoded: [None; IN_FLIGHT],
            }),
        }
    }

    /// A frame with presentation timestamp `pts_ns` goes to the encoder now.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn encode_submitted(&self, pts_ns: i64) {
        self.encode_submitted_at(pts_ns, Instant::now());
    }

    #[cfg(any(target_os = "macos", target_os = "linux", test))]
    fn encode_submitted_at(&self, pts_ns: i64, now: Instant) {
        if let Ok(mut t) = self.tables.lock() {
            let slot = t.next_submitted;
            t.submitted[slot] = Some((pts_ns, now));
            t.next_submitted = (slot + 1) % IN_FLIGHT;
        }
    }

    /// The encoder produced frame `frame_id` from the submission stamped
    /// `pts_ns`.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn encode_finished(&self, frame_id: u64, pts_ns: i64) {
        self.encode_finished_at(frame_id, pts_ns, Instant::now());
    }

    #[cfg(any(target_os = "macos", target_os = "linux", test))]
    fn encode_finished_at(&self, frame_id: u64, pts_ns: i64, now: Instant) {
        let Ok(mut t) = self.tables.lock() else {
            return;
        };
        let submitted = t
            .submitted
            .iter_mut()
            .find(|s| s.is_some_and(|(pts, _)| pts == pts_ns))
            .and_then(Option::take);
        #[allow(clippy::cast_possible_truncation)]
        let slot = (frame_id % IN_FLIGHT as u64) as usize;
        t.encoded[slot] = submitted.map(|(_, at)| Encoded {
            frame_id,
            encode: now.saturating_duration_since(at),
            output_at: now,
        });
    }

    /// The sender starts on frame `frame_id`: writes its row.
    pub fn frame_sent(&self, frame_id: u64) {
        let send_unix_us = csv_log::unix_micros();
        self.frame_sent_at(frame_id, Instant::now(), send_unix_us);
    }

    fn frame_sent_at(&self, frame_id: u64, now: Instant, send_unix_us: Option<u64>) {
        #[allow(clippy::cast_possible_truncation)]
        let slot = (frame_id % IN_FLIGHT as u64) as usize;
        let encoded = self
            .tables
            .lock()
            .ok()
            .and_then(|mut t| t.encoded[slot].take())
            .filter(|e| e.frame_id == frame_id);
        self.log.record(HostRow {
            frame_id,
            capture: None,
            encode: encoded.map(|e| e.encode),
            queue: encoded.map(|e| now.saturating_duration_since(e.output_at)),
            send_unix_us,
        });
    }

    /// Rows dropped because the writer fell behind.
    pub fn dropped(&self) -> u64 {
        self.log.dropped()
    }
}

static LATENCY: OnceLock<HostLatency> = OnceLock::new();

/// Starts writing the latency CSV to `path`. Only the first call has an effect.
///
/// # Errors
/// Returns the error from creating the file.
pub fn install(path: &Path) -> std::io::Result<()> {
    let log = CsvLog::create(path)?;
    let _ = LATENCY.set(HostLatency::new(log));
    Ok(())
}

/// The latency CSV, when `--latency-csv` asked for one.
#[inline]
pub fn get() -> Option<&'static HostLatency> {
    LATENCY.get()
}

/// Writes the rows still queued and flushes the file.
pub fn finish() {
    if let Some(latency) = get() {
        if let Err(e) = latency.log.close() {
            tracing::warn!("latency CSV: {e}");
        }
        let dropped = latency.dropped();
        if dropped > 0 {
            tracing::warn!(
                dropped,
                "latency CSV: rows dropped while the writer was behind"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::Arc;

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn rows(out: &Shared) -> Vec<String> {
        String::from_utf8(out.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn row_format_leaves_unmeasured_stages_empty() {
        let mut out = Vec::new();
        HostRow {
            frame_id: 42,
            capture: None,
            encode: Some(Duration::from_micros(6_250)),
            queue: Some(Duration::from_micros(80)),
            send_unix_us: Some(1_765_000_000_123_456),
        }
        .write_row(&mut out)
        .unwrap();
        assert_eq!(out, b"42,,6.250,0.080,1765000000123456");
    }

    #[test]
    fn stages_are_matched_by_pts_and_frame_id() {
        let out = Shared::default();
        let latency = HostLatency::new(CsvLog::with_writer(out.clone(), 16).unwrap());
        let t0 = Instant::now();
        let ms = Duration::from_millis;

        latency.encode_submitted_at(1_000, t0);
        latency.encode_submitted_at(2_000, t0 + ms(16));
        // The encoder answers the second submission first.
        latency.encode_finished_at(8, 2_000, t0 + ms(21));
        latency.encode_finished_at(7, 1_000, t0 + ms(23));
        latency.frame_sent_at(7, t0 + ms(24), Some(100));
        latency.frame_sent_at(8, t0 + ms(25), Some(200));
        // Never seen by the encoder hooks (the placeholder path): only the
        // send time is known.
        latency.frame_sent_at(9, t0 + ms(26), Some(300));
        latency.log.close().unwrap();

        assert_eq!(
            rows(&out),
            [
                HostRow::HEADER,
                "7,,23.000,1.000,100",
                "8,,5.000,4.000,200",
                "9,,,,300",
            ]
        );
    }

    #[test]
    fn a_stale_slot_is_not_taken_for_another_frame() {
        let out = Shared::default();
        let latency = HostLatency::new(CsvLog::with_writer(out.clone(), 16).unwrap());
        let t0 = Instant::now();
        latency.encode_submitted_at(5, t0);
        latency.encode_finished_at(1, 5, t0);
        // Same slot, other frame: frame 1 was skipped by the sender.
        latency.frame_sent_at(1 + IN_FLIGHT as u64, t0, None);
        latency.log.close().unwrap();
        assert_eq!(rows(&out)[1], format!("{},,,,", 1 + IN_FLIGHT));
    }
}
