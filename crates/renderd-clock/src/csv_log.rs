//! Per-frame CSV logging off the hot path (#134).
//!
//! The daemons' `--latency-csv` option writes one row per frame. The thread
//! that has the numbers — capture, encode, the network task, the presenter —
//! must never wait on a disk, so a row is a small `Copy` value handed to a
//! bounded channel with `try_send`, and a writer thread formats it into a
//! [`BufWriter`]. When the channel is full the row is dropped and counted:
//! a gap in the log is better than a stall in the stream.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Rows the channel holds before new ones are dropped: four seconds at 240 fps.
pub const DEFAULT_CAPACITY: usize = 1024;

/// Longest a written row may sit in the buffer before it reaches the file.
const FLUSH_EVERY: Duration = Duration::from_millis(100);

/// One CSV row.
pub trait CsvRow: Send + 'static {
    /// The header line, without the line break.
    const HEADER: &'static str;

    /// Writes the row, without the line break.
    ///
    /// # Errors
    /// Returns what `out` returns.
    fn write_row(&self, out: &mut dyn Write) -> io::Result<()>;
}

/// Writes `value` as milliseconds with microsecond precision, or nothing
/// for `None`. A stage that was not measured stays empty rather than 0.
///
/// # Errors
/// Returns what `out` returns.
pub fn write_ms(out: &mut dyn Write, value: Option<Duration>) -> io::Result<()> {
    value.map_or(Ok(()), |d| {
        let micros = d.as_micros();
        write!(out, "{}.{:03}", micros / 1000, micros % 1000)
    })
}

/// Writes `value`, or nothing for `None`.
///
/// # Errors
/// Returns what `out` returns.
pub fn write_opt<T: std::fmt::Display>(out: &mut dyn Write, value: Option<T>) -> io::Result<()> {
    value.map_or(Ok(()), |v| write!(out, "{v}"))
}

/// Microseconds since the Unix epoch on the system clock, the one clock two
/// machines can share (through NTP or PTP). `None` if the clock is before 1970.
#[must_use]
pub fn unix_micros() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_micros()).ok())
}

/// A CSV file fed by a writer thread through a bounded channel.
#[derive(Debug)]
pub struct CsvLog<R: CsvRow> {
    tx: Mutex<Option<SyncSender<R>>>,
    dropped: AtomicU64,
    writer: Mutex<Option<JoinHandle<io::Result<()>>>>,
}

impl<R: CsvRow> CsvLog<R> {
    /// Creates (or truncates) `path`, writes the header and starts the writer.
    ///
    /// # Errors
    /// Returns the error from creating the file or starting the thread.
    pub fn create(path: &Path) -> io::Result<Self> {
        Self::with_writer(File::create(path)?, DEFAULT_CAPACITY)
    }

    /// Starts a writer thread writing the header and then every row to `out`,
    /// with room for `capacity` rows in flight.
    ///
    /// # Errors
    /// Returns the error from starting the thread.
    pub fn with_writer<W: Write + Send + 'static>(out: W, capacity: usize) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<R>(capacity.max(1));
        let writer = std::thread::Builder::new()
            .name("latency-csv".into())
            .spawn(move || {
                let mut out = BufWriter::new(out);
                writeln!(out, "{}", R::HEADER)?;
                out.flush()?;
                let mut last_flush = Instant::now();
                loop {
                    match rx.recv_timeout(FLUSH_EVERY) {
                        Ok(row) => {
                            row.write_row(&mut out)?;
                            out.write_all(b"\n")?;
                            if last_flush.elapsed() >= FLUSH_EVERY {
                                out.flush()?;
                                last_flush = Instant::now();
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            out.flush()?;
                            last_flush = Instant::now();
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
                out.flush()
            })?;
        Ok(Self {
            tx: Mutex::new(Some(tx)),
            dropped: AtomicU64::new(0),
            writer: Mutex::new(Some(writer)),
        })
    }

    /// Queues `row` without blocking. Returns `false`, and counts the row as
    /// dropped, if the writer is behind or gone.
    pub fn record(&self, row: R) -> bool {
        let sent = self
            .tx
            .lock()
            .is_ok_and(|tx| tx.as_ref().is_some_and(|tx| tx.try_send(row).is_ok()));
        if !sent {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        sent
    }

    /// Rows dropped so far.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Stops taking rows, writes those already queued and flushes the file.
    /// Later calls do nothing.
    ///
    /// # Errors
    /// Returns the first write error the writer met.
    pub fn close(&self) -> io::Result<()> {
        if let Ok(mut tx) = self.tx.lock() {
            tx.take();
        }
        let handle = self.writer.lock().ok().and_then(|mut w| w.take());
        handle.map_or(Ok(()), |handle| {
            handle
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("latency CSV writer panicked")))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Debug, Clone, Copy)]
    struct Row {
        id: u64,
        ms: Option<Duration>,
        at: Option<u64>,
    }

    impl CsvRow for Row {
        const HEADER: &'static str = "frame_id,stage_ms,at_us";
        fn write_row(&self, out: &mut dyn Write) -> io::Result<()> {
            write!(out, "{},", self.id)?;
            write_ms(out, self.ms)?;
            out.write_all(b",")?;
            write_opt(out, self.at)
        }
    }

    /// A writer the test can read back after the log is closed.
    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Shared {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    #[test]
    fn rows_are_written_in_order_with_empty_cells_for_none() {
        let out = Shared::default();
        let log = CsvLog::with_writer(out.clone(), 16).unwrap();
        assert!(log.record(Row {
            id: 1,
            ms: Some(Duration::from_micros(6_543)),
            at: Some(1_700_000_000_000_000),
        }));
        assert!(log.record(Row {
            id: 2,
            ms: None,
            at: None,
        }));
        assert!(log.record(Row {
            id: 3,
            ms: Some(Duration::from_nanos(999)),
            at: Some(5),
        }));
        log.close().unwrap();
        assert_eq!(
            out.text(),
            "frame_id,stage_ms,at_us\n1,6.543,1700000000000000\n2,,\n3,0.000,5\n"
        );
        assert_eq!(log.dropped(), 0);
    }

    #[test]
    fn a_full_channel_drops_rows_instead_of_blocking() {
        /// A writer that blocks until told to go on.
        struct Gate(Arc<(Mutex<bool>, std::sync::Condvar)>, Shared);
        impl Write for Gate {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                let (open, cv) = &*self.0;
                drop(cv.wait_while(open.lock().unwrap(), |open| !*open).unwrap());
                self.1.write(buf)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let out = Shared::default();
        let log = CsvLog::with_writer(Gate(Arc::clone(&gate), out.clone()), 2).unwrap();
        let row = |id| Row {
            id,
            ms: None,
            at: None,
        };
        // The writer is stuck on the header: at most the two queued rows and
        // the one it may have taken are accepted, and record never waits.
        let started = Instant::now();
        let accepted = (0..100).filter(|&id| log.record(row(id))).count();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!((2..=3).contains(&accepted), "{accepted}");
        assert_eq!(log.dropped(), 100 - accepted as u64);

        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        log.close().unwrap();
        assert_eq!(out.text().lines().count(), 1 + accepted);
        assert!(!log.record(row(7)), "closed");
    }

    #[test]
    fn a_file_gets_the_header_and_rows() {
        let path = std::env::temp_dir().join(format!(
            "renderd-csv-log-{}-{:?}.csv",
            std::process::id(),
            std::thread::current().id()
        ));
        let log = CsvLog::<Row>::create(&path).unwrap();
        log.record(Row {
            id: 9,
            ms: Some(Duration::from_millis(2)),
            at: None,
        });
        log.close().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(text, "frame_id,stage_ms,at_us\n9,2.000,\n");
    }

    #[test]
    fn unix_micros_is_after_2020() {
        assert!(unix_micros().unwrap() > 1_577_836_800_000_000);
    }
}
