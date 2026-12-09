//! Per-frame latency CSV for `--latency-csv` (#134).
//!
//! One row per frame presented:
//!
//! ```text
//! frame_id,recv_unix_us,transport_ms,reassembly_ms,decode_ms,present_ms
//! ```
//!
//! - `recv_unix_us`: the system clock when the frame's first datagram was
//!   read, in microseconds since the Unix epoch. `latency-bench merge`
//!   subtracts the host's `send_unix_us` from it for the transport stage.
//! - `transport_ms` is left empty. The viewer does not know when the host
//!   sent the frame: the wire carries only a 24-bit capture timestamp on the
//!   host's monotonic clock, and the two machines run no clock-offset
//!   exchange that could map it onto the viewer's. The merge computes it from
//!   the two system clocks instead, which needs them in agreement (NTP, PTP,
//!   or one machine over loopback).
//! - `reassembly_ms`: from the first datagram read until the whole frame is
//!   handed to the decoder. That includes waiting for retransmits, for an
//!   earlier frame in decode order, and for the frames ahead of it in the
//!   same receive pass to be decoded.
//! - `decode_ms`: from the hand-off to the decoder until the receive loop
//!   collects the decoded picture, measured here rather than taken from the
//!   decoder, whose own figure is a placeholder on some backends.
//! - `present_ms`: from the decoded picture until the renderer's `present`
//!   call returns. The time the display then takes to scan it out is not
//!   measured.
//!
//! Frames that are decoded but replaced by a newer one before they are
//! shown get no row. When the option is off nothing here is touched beyond
//! one atomic load per datagram and per frame.

use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use renderd_clock::csv_log::{self, CsvLog, CsvRow};

/// Frames whose timing is kept while they move through the viewer.
const IN_FLIGHT: usize = 128;

/// One row of the viewer CSV.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewerRow {
    /// Frame id on the wire.
    pub frame_id: u64,
    /// System clock when the first datagram was read, Unix microseconds.
    pub recv_unix_us: Option<u64>,
    /// Host send to first datagram read. Not measurable here (see the module notes).
    pub transport: Option<Duration>,
    /// First datagram read until the frame went to the decoder.
    pub reassembly: Option<Duration>,
    /// Hand-off to the decoder until the decoded picture was collected.
    pub decode: Option<Duration>,
    /// Decoded picture until `present` returned.
    pub present: Option<Duration>,
}

impl CsvRow for ViewerRow {
    const HEADER: &'static str =
        "frame_id,recv_unix_us,transport_ms,reassembly_ms,decode_ms,present_ms";

    fn write_row(&self, out: &mut dyn std::io::Write) -> std::io::Result<()> {
        write!(out, "{},", self.frame_id)?;
        csv_log::write_opt(out, self.recv_unix_us)?;
        for stage in [self.transport, self.reassembly, self.decode, self.present] {
            out.write_all(b",")?;
            csv_log::write_ms(out, stage)?;
        }
        Ok(())
    }
}

/// Timestamps of one frame on its way through the viewer.
#[derive(Debug, Clone, Copy)]
struct Entry {
    frame_id: u64,
    recv_unix_us: Option<u64>,
    first_at: Instant,
    submitted_at: Option<Instant>,
    decoded_at: Option<Instant>,
}

/// Per-frame timing for the CSV.
#[derive(Debug)]
pub struct ViewerLatency {
    log: CsvLog<ViewerRow>,
    /// Indexed by `frame_id % IN_FLIGHT`, so the hot path never allocates.
    entries: Mutex<[Option<Entry>; IN_FLIGHT]>,
}

#[allow(clippy::cast_possible_truncation)]
const fn slot(frame_id: u64) -> usize {
    (frame_id % IN_FLIGHT as u64) as usize
}

impl ViewerLatency {
    /// Timing that writes its rows to `log`.
    #[must_use]
    pub const fn new(log: CsvLog<ViewerRow>) -> Self {
        Self {
            log,
            entries: Mutex::new([None; IN_FLIGHT]),
        }
    }

    /// A datagram of `frame_id` was read at `now`. Only the first one counts.
    pub fn fragment_arrived(&self, frame_id: u64, now: Instant) {
        self.fragment_arrived_with(frame_id, now, csv_log::unix_micros);
    }

    fn fragment_arrived_with(&self, frame_id: u64, now: Instant, unix: fn() -> Option<u64>) {
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        let entry = &mut entries[slot(frame_id)];
        if entry.is_some_and(|e| e.frame_id == frame_id) {
            return;
        }
        *entry = Some(Entry {
            frame_id,
            recv_unix_us: unix(),
            first_at: now,
            submitted_at: None,
            decoded_at: None,
        });
    }

    /// `frame_id` is handed to the decoder now.
    pub fn decode_submitted(&self, frame_id: u64) {
        self.update(frame_id, |e| e.submitted_at = Some(Instant::now()));
    }

    /// The decoded picture of `frame_id` was collected now.
    pub fn decoded(&self, frame_id: u64) {
        self.update(frame_id, |e| e.decoded_at = Some(Instant::now()));
    }

    fn update(&self, frame_id: u64, f: impl FnOnce(&mut Entry)) {
        if let Ok(mut entries) = self.entries.lock() {
            if let Some(e) = entries[slot(frame_id)]
                .as_mut()
                .filter(|e| e.frame_id == frame_id)
            {
                f(e);
            }
        }
    }

    /// `frame_id`'s `present` call returned now: writes its row.
    pub fn presented(&self, frame_id: u64) {
        self.presented_at(frame_id, Instant::now());
    }

    fn presented_at(&self, frame_id: u64, now: Instant) {
        let entry = self
            .entries
            .lock()
            .ok()
            .and_then(|mut entries| entries[slot(frame_id)].take())
            .filter(|e| e.frame_id == frame_id);
        let since = |later: Option<Instant>, earlier: Option<Instant>| {
            Some(later?.saturating_duration_since(earlier?))
        };
        self.log.record(ViewerRow {
            frame_id,
            recv_unix_us: entry.and_then(|e| e.recv_unix_us),
            transport: None,
            reassembly: entry.and_then(|e| since(e.submitted_at, Some(e.first_at))),
            decode: entry.and_then(|e| since(e.decoded_at, e.submitted_at)),
            present: entry.and_then(|e| since(Some(now), e.decoded_at)),
        });
    }

    /// Rows dropped because the writer fell behind.
    pub fn dropped(&self) -> u64 {
        self.log.dropped()
    }
}

static LATENCY: OnceLock<ViewerLatency> = OnceLock::new();

/// Starts writing the latency CSV to `path`. Only the first call has an effect.
///
/// # Errors
/// Returns the error from creating the file.
pub fn install(path: &Path) -> std::io::Result<()> {
    let log = CsvLog::create(path)?;
    let _ = LATENCY.set(ViewerLatency::new(log));
    Ok(())
}

/// The latency CSV, when `--latency-csv` asked for one.
#[inline]
pub fn get() -> Option<&'static ViewerLatency> {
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
    fn row_format_leaves_transport_empty() {
        let mut out = Vec::new();
        ViewerRow {
            frame_id: 3,
            recv_unix_us: Some(1_765_000_000_000_001),
            transport: None,
            reassembly: Some(Duration::from_micros(310)),
            decode: Some(Duration::from_micros(2_050)),
            present: Some(Duration::from_micros(1_500)),
        }
        .write_row(&mut out)
        .unwrap();
        assert_eq!(out, b"3,1765000000000001,,0.310,2.050,1.500");
    }

    #[test]
    fn stages_follow_one_frame_and_first_fragment_wins() {
        let out = Shared::default();
        let latency = ViewerLatency::new(CsvLog::with_writer(out.clone(), 16).unwrap());
        let t0 = Instant::now();
        latency.fragment_arrived_with(5, t0, || Some(1_000));
        // A later fragment or a retransmit of the same frame changes nothing.
        latency.fragment_arrived_with(5, t0 + Duration::from_millis(3), || Some(4_000));
        latency.decode_submitted(5);
        latency.decoded(5);
        latency.presented_at(5, Instant::now() + Duration::from_millis(2));
        latency.log.close().unwrap();

        let rows = rows(&out);
        assert_eq!(rows[0], ViewerRow::HEADER);
        let cells: Vec<&str> = rows[1].split(',').collect();
        assert_eq!(&cells[..3], ["5", "1000", ""]);
        let ms = |s: &str| s.parse::<f64>().unwrap();
        assert!(ms(cells[3]) >= 0.0, "reassembly {}", cells[3]);
        assert!(ms(cells[4]) >= 0.0, "decode {}", cells[4]);
        assert!(ms(cells[5]) >= 2.0, "present {}", cells[5]);
    }

    #[test]
    fn a_frame_never_seen_gets_an_empty_row() {
        let out = Shared::default();
        let latency = ViewerLatency::new(CsvLog::with_writer(out.clone(), 16).unwrap());
        latency.fragment_arrived_with(1, Instant::now(), || Some(7));
        // Same slot, other frame: the stale entry is not used for it.
        let other = 1 + IN_FLIGHT as u64;
        latency.decode_submitted(other);
        latency.presented(other);
        latency.log.close().unwrap();
        assert_eq!(rows(&out)[1], format!("{other},,,,,"));
    }
}
