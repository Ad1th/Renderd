//! Joins the per-frame CSVs the two daemons write into the input of
//! [`crate::report`] (#134).
//!
//! `renderd-host --latency-csv` writes:
//!
//! ```text
//! frame_id,capture_ms,encode_ms,queue_ms,send_unix_us
//! ```
//!
//! `renderd-viewer --latency-csv` writes:
//!
//! ```text
//! frame_id,recv_unix_us,transport_ms,reassembly_ms,decode_ms,present_ms
//! ```
//!
//! Rows are joined on `frame_id`. A frame missing from either file is
//! skipped. A stage left empty by both daemons cannot be reported, so the
//! frame is skipped too, unless the caller asked to count that stage as zero.
//!
//! Transport is the host's `queue_ms` (the frame's wait between the encoder
//! and the sender, when the column is there) plus the network part: the
//! viewer's `transport_ms` when it holds a value, otherwise
//! `recv_unix_us - send_unix_us`, the host's wall clock when the sender
//! started on the frame and the viewer's when its first datagram was read.
//! That is only as
//! good as the agreement between the two system clocks, so run both machines
//! on NTP or PTP (or one machine over loopback). A negative result means the
//! clocks disagree, and the frame is skipped rather than reported.

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::report::STAGES;

/// Errors reading one of the two CSVs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeError {
    /// A file has no header line.
    Empty(Side),
    /// A required column is missing from a file's header.
    MissingColumn(Side, &'static str),
    /// A value is not a number.
    BadValue {
        /// Which file.
        side: Side,
        /// 1-based line number.
        line: usize,
        /// Column name.
        column: &'static str,
    },
}

/// Which daemon wrote a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// `renderd-host`.
    Host,
    /// `renderd-viewer`.
    Viewer,
}

impl std::fmt::Display for Side {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Host => "host CSV",
            Self::Viewer => "viewer CSV",
        })
    }
}

impl std::fmt::Display for MergeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty(side) => write!(f, "{side}: no header line"),
            Self::MissingColumn(side, c) => {
                write!(f, "{side}: column `{c}` is missing from the header")
            }
            Self::BadValue { side, line, column } => {
                write!(f, "{side}, line {line}: `{column}` is not a number")
            }
        }
    }
}

/// The merged CSV and what was left out of it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Merged {
    /// CSV text in the format [`crate::report::from_csv`] reads, with a
    /// leading `frame_id` column.
    pub csv: String,
    /// Frames written.
    pub joined: usize,
    /// Frames only the host wrote: not presented, or the viewer dropped the row.
    pub host_only: usize,
    /// Frames only the viewer wrote: the host dropped the row.
    pub viewer_only: usize,
    /// Frames in both files skipped because a stage had no value, per stage
    /// in [`STAGES`] order.
    pub missing: [usize; STAGES.len()],
    /// Frames skipped because the viewer received them before the host sent
    /// them, by the two wall clocks.
    pub clock_skew: usize,
}

impl Merged {
    /// One line per kind of skipped frame, for standard error.
    #[must_use]
    pub fn summary(&self) -> String {
        let mut out = format!(
            "merged {} frames; {} only on the host, {} only on the viewer\n",
            self.joined, self.host_only, self.viewer_only
        );
        for (stage, &count) in STAGES.iter().zip(&self.missing) {
            if count > 0 {
                let _ = writeln!(
                    out,
                    "skipped {count} frames with no `{}` value (see --assume-zero)",
                    stage.name
                );
            }
        }
        if self.clock_skew > 0 {
            let _ = writeln!(
                out,
                "skipped {} frames received before they were sent: the host and viewer clocks are not in sync",
                self.clock_skew
            );
        }
        out
    }
}

/// One parsed file: the column index of each wanted name, then its rows.
struct Table<'a> {
    columns: Vec<usize>,
    rows: Vec<(usize, Vec<&'a str>)>,
}

fn table<'a>(text: &'a str, side: Side, wanted: &[&'static str]) -> Result<Table<'a>, MergeError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with('#'));
    let (_, header) = lines.next().ok_or(MergeError::Empty(side))?;
    let names: Vec<&str> = header.split(',').map(str::trim).collect();
    let columns = wanted
        .iter()
        .map(|w| {
            names
                .iter()
                .position(|n| n.eq_ignore_ascii_case(w))
                .ok_or(MergeError::MissingColumn(side, w))
        })
        .collect::<Result<_, _>>()?;
    let rows = lines
        .map(|(i, l)| (i + 1, l.split(',').map(str::trim).collect()))
        .collect();
    Ok(Table { columns, rows })
}

/// The value of column `index` of `wanted`, `None` when empty or absent.
fn cell<T: std::str::FromStr>(
    table: &Table<'_>,
    row: &(usize, Vec<&str>),
    side: Side,
    wanted: &[&'static str],
    index: usize,
) -> Result<Option<T>, MergeError> {
    let raw = row.1.get(table.columns[index]).copied().unwrap_or("");
    if raw.is_empty() {
        return Ok(None);
    }
    raw.parse().map(Some).map_err(|_| MergeError::BadValue {
        side,
        line: row.0,
        column: wanted[index],
    })
}

const HOST_COLUMNS: [&str; 4] = ["frame_id", "capture_ms", "encode_ms", "send_unix_us"];
/// Optional host column, counted as 0 ms when the file has none.
const QUEUE_COLUMN: &str = "queue_ms";
const VIEWER_COLUMNS: [&str; 6] = [
    "frame_id",
    "recv_unix_us",
    "transport_ms",
    "reassembly_ms",
    "decode_ms",
    "present_ms",
];

/// Host values of one frame: capture, encode, send queue, send time.
type HostValues = (Option<f64>, Option<f64>, Option<f64>, Option<i64>);

/// Joins `host` and `viewer` CSV text on `frame_id`.
///
/// `assume_zero` holds stage names (as in [`STAGES`]) to count as 0 ms when
/// they have no value, instead of skipping the frame.
///
/// # Errors
/// Returns [`MergeError`] if a file lacks a header or a column, or holds a
/// value that is not a number. A row without a `frame_id` is ignored.
pub fn merge(host: &str, viewer: &str, assume_zero: &[&str]) -> Result<Merged, MergeError> {
    let h = table(host, Side::Host, &HOST_COLUMNS)?;
    let queue_column = table(host, Side::Host, &[QUEUE_COLUMN])
        .ok()
        .map(|t| t.columns[0]);
    let mut host_rows: HashMap<u64, HostValues> = HashMap::with_capacity(h.rows.len());
    for row in &h.rows {
        let Some(id) = cell::<u64>(&h, row, Side::Host, &HOST_COLUMNS, 0)? else {
            continue;
        };
        let capture = cell(&h, row, Side::Host, &HOST_COLUMNS, 1)?;
        let encode = cell(&h, row, Side::Host, &HOST_COLUMNS, 2)?;
        let sent = cell(&h, row, Side::Host, &HOST_COLUMNS, 3)?;
        let queue = match queue_column {
            None => Some(0.0),
            Some(col) => match row.1.get(col).copied().unwrap_or("") {
                "" => None,
                raw => Some(raw.parse().map_err(|_| MergeError::BadValue {
                    side: Side::Host,
                    line: row.0,
                    column: QUEUE_COLUMN,
                })?),
            },
        };
        host_rows.insert(id, (capture, encode, queue, sent));
    }

    let v = table(viewer, Side::Viewer, &VIEWER_COLUMNS)?;
    let zero: Vec<bool> = STAGES
        .iter()
        .map(|s| assume_zero.iter().any(|z| z.eq_ignore_ascii_case(s.name)))
        .collect();
    let mut merged = Merged::default();
    let mut matched = 0usize;
    let mut out_rows: Vec<(u64, [f64; STAGES.len()])> = Vec::new();
    for row in &v.rows {
        let Some(id) = cell::<u64>(&v, row, Side::Viewer, &VIEWER_COLUMNS, 0)? else {
            continue;
        };
        let recv: Option<i64> = cell(&v, row, Side::Viewer, &VIEWER_COLUMNS, 1)?;
        let transport: Option<f64> = cell(&v, row, Side::Viewer, &VIEWER_COLUMNS, 2)?;
        let reassembly = cell(&v, row, Side::Viewer, &VIEWER_COLUMNS, 3)?;
        let decode = cell(&v, row, Side::Viewer, &VIEWER_COLUMNS, 4)?;
        let present = cell(&v, row, Side::Viewer, &VIEWER_COLUMNS, 5)?;
        let Some(&(capture, encode, queue, sent)) = host_rows.get(&id) else {
            merged.viewer_only += 1;
            continue;
        };
        matched += 1;

        #[allow(clippy::cast_precision_loss)]
        let network = transport.or_else(|| Some((recv? - sent?) as f64 / 1000.0));
        if network.is_some_and(|t| t < 0.0) {
            merged.clock_skew += 1;
            continue;
        }
        let transport = network.zip(queue).map(|(n, q)| n + q);
        let values = [capture, encode, transport, reassembly, decode, present];
        let mut stages = [0.0; STAGES.len()];
        let mut complete = true;
        for (i, value) in values.iter().enumerate() {
            match value {
                Some(v) => stages[i] = *v,
                None if zero[i] => {}
                None => {
                    merged.missing[i] += 1;
                    complete = false;
                    break;
                }
            }
        }
        if complete {
            out_rows.push((id, stages));
        }
    }
    merged.host_only = host_rows.len().saturating_sub(matched);

    out_rows.sort_by_key(|(id, _)| *id);
    out_rows.dedup_by_key(|(id, _)| *id);
    merged.csv.push_str("frame_id");
    for stage in STAGES {
        merged.csv.push(',');
        merged.csv.push_str(stage.name);
    }
    merged.csv.push('\n');
    for (id, stages) in &out_rows {
        let _ = write!(merged.csv, "{id}");
        for v in stages {
            let _ = write!(merged.csv, ",{v:.3}");
        }
        merged.csv.push('\n');
    }
    merged.joined = out_rows.len();
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "frame_id,capture_ms,encode_ms,queue_ms,send_unix_us\n";
    const VIEWER: &str = "frame_id,recv_unix_us,transport_ms,reassembly_ms,decode_ms,present_ms\n";

    #[test]
    fn joins_on_frame_id_and_skips_one_sided_frames() {
        let host =
            format!("{HOST}1,2.0,6.5,0.1,1000000\n2,2.0,7.0,0.2,1016000\n3,1.0,5.0,0,1032000\n");
        // Frame 1 never presented; frame 4 is unknown to the host.
        let viewer = format!(
            "{VIEWER}3,1033500,,0.250,2.000,1.500\n2,1017000,,0.300,2.100,1.600\n4,1049000,,0.3,2,1\n"
        );
        let merged = merge(&host, &viewer, &[]).unwrap();
        assert_eq!(merged.joined, 2);
        assert_eq!(merged.host_only, 1);
        assert_eq!(merged.viewer_only, 1);
        assert_eq!(
            merged.csv,
            "frame_id,capture,encode,transport,reassembly,decode,present\n\
             2,2.000,7.000,1.200,0.300,2.100,1.600\n\
             3,1.000,5.000,1.500,0.250,2.000,1.500\n"
        );
        // What comes out is what `report` reads.
        let report = crate::report::from_csv(&merged.csv).unwrap();
        assert_eq!(report.frames, 2);
    }

    #[test]
    fn a_viewer_transport_value_wins_over_the_clocks() {
        let host = format!("{HOST}7,1,1,0.25,5000\n");
        let viewer = format!("{VIEWER}7,1000,0.750,0.1,0.1,0.1\n");
        let merged = merge(&host, &viewer, &[]).unwrap();
        assert!(merged
            .csv
            .ends_with("7,1.000,1.000,1.000,0.100,0.100,0.100\n"));
        assert_eq!(merged.clock_skew, 0);
    }

    #[test]
    fn negative_transport_is_clock_skew() {
        let host = format!("{HOST}1,1,1,0,5000\n");
        let viewer = format!("{VIEWER}1,4000,,0.1,0.1,0.1\n");
        let merged = merge(&host, &viewer, &[]).unwrap();
        assert_eq!(merged.joined, 0);
        assert_eq!(merged.clock_skew, 1);
        assert!(merged.summary().contains("not in sync"));
    }

    #[test]
    fn empty_stages_skip_the_frame_unless_assumed_zero() {
        // The host leaves capture empty where it cannot measure it.
        let host = format!("{HOST}1,,6,0,1000\n2,,6,0,2000\n");
        let viewer = format!("{VIEWER}1,2000,,0.2,2,1\n2,,,0.2,2,1\n");
        let merged = merge(&host, &viewer, &[]).unwrap();
        assert_eq!(merged.joined, 0);
        assert_eq!(merged.missing[0], 2, "capture");
        assert!(merged.summary().contains("no `capture` value"));

        let merged = merge(&host, &viewer, &["capture"]).unwrap();
        assert_eq!(merged.joined, 1);
        assert_eq!(merged.missing[2], 1, "frame 2 has no transport");
        assert!(merged
            .csv
            .contains("\n1,0.000,6.000,1.000,0.200,2.000,1.000\n"));
    }

    #[test]
    fn columns_by_name_with_comments_and_a_bom() {
        // An older host file without `queue_ms`.
        let host = "\u{feff}# host\nsend_unix_us,encode_ms,frame_id,capture_ms\n3000,4,9,1\n";
        let viewer = "present_ms,decode_ms,reassembly_ms,transport_ms,recv_unix_us,frame_id\n\
                      1,2,0.5,,5000,9\n";
        let merged = merge(host, viewer, &[]).unwrap();
        assert!(merged
            .csv
            .ends_with("9,1.000,4.000,2.000,0.500,2.000,1.000\n"));
    }

    #[test]
    fn an_unknown_send_queue_leaves_transport_unknown() {
        let host = format!("{HOST}1,1,,,1000\n");
        let viewer = format!("{VIEWER}1,2000,,0.1,0.1,0.1\n");
        let merged = merge(&host, &viewer, &[]).unwrap();
        assert_eq!(merged.missing[1], 1, "encode is checked first");
        let merged = merge(&host, &viewer, &["encode"]).unwrap();
        assert_eq!(merged.missing[2], 1, "transport");
    }

    #[test]
    fn bad_input_is_reported() {
        assert_eq!(merge("", VIEWER, &[]), Err(MergeError::Empty(Side::Host)));
        assert_eq!(
            merge("frame_id,capture_ms\n", VIEWER, &[]),
            Err(MergeError::MissingColumn(Side::Host, "encode_ms"))
        );
        assert_eq!(
            merge(HOST, "frame_id\n", &[]),
            Err(MergeError::MissingColumn(Side::Viewer, "recv_unix_us"))
        );
        assert_eq!(
            merge(&format!("{HOST}1,x,1,1,1\n"), VIEWER, &[]),
            Err(MergeError::BadValue {
                side: Side::Host,
                line: 2,
                column: "capture_ms"
            })
        );
    }
}
