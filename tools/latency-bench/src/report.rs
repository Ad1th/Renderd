//! Glass-to-glass latency report against the RFC-0002 §19 stage budget (#134).
//!
//! Input is a CSV file with one row per frame and one column per stage, in
//! milliseconds:
//!
//! ```text
//! capture,encode,transport,reassembly,decode,present
//! 2.1,6.8,0.9,0.3,2.2,1.6
//! ```
//!
//! Columns may come in any order and extra columns are ignored. The report
//! takes the 95th percentile of each stage and of each frame's total, and
//! checks them against the budget. A frame's total is the sum of its stages.

use std::fmt::Write as _;

/// One pipeline stage and its p95 budget.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stage {
    /// Column name in the CSV.
    pub name: &'static str,
    /// Budget for the stage's 95th percentile, in milliseconds.
    pub budget_ms: f64,
}

/// The stage budget from RFC-0002 §19, in pipeline order.
pub const STAGES: [Stage; 6] = [
    Stage {
        name: "capture",
        budget_ms: 5.0,
    },
    Stage {
        name: "encode",
        budget_ms: 8.0,
    },
    Stage {
        name: "transport",
        budget_ms: 8.0,
    },
    Stage {
        name: "reassembly",
        budget_ms: 2.0,
    },
    Stage {
        name: "decode",
        budget_ms: 7.0,
    },
    Stage {
        name: "present",
        budget_ms: 4.0,
    },
];

/// Budget for the 95th percentile of the whole glass-to-glass time.
pub const TOTAL_BUDGET_MS: f64 = 30.0;

/// One stage's measured percentiles.
#[derive(Debug, Clone, PartialEq)]
pub struct StageResult {
    /// Stage name, or `total`.
    pub name: &'static str,
    /// Median, in milliseconds.
    pub p50_ms: f64,
    /// 95th percentile, in milliseconds.
    pub p95_ms: f64,
    /// Budget for the 95th percentile, in milliseconds.
    pub budget_ms: f64,
}

impl StageResult {
    /// Whether the 95th percentile is within budget.
    #[must_use]
    pub fn passes(&self) -> bool {
        self.p95_ms <= self.budget_ms
    }
}

/// The full report.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// Frames measured.
    pub frames: usize,
    /// Each stage, then `total` last.
    pub stages: Vec<StageResult>,
}

impl Report {
    /// Whether every stage and the total are within budget.
    #[must_use]
    pub fn passes(&self) -> bool {
        self.stages.iter().all(StageResult::passes)
    }

    /// The report as a table for the terminal.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "Glass-to-glass latency, {} frames (RFC-0002 §19)",
            self.frames
        );
        let _ = writeln!(
            out,
            " {:<12} {:>9} {:>9} {:>9}  result",
            "stage", "p50 ms", "p95 ms", "budget"
        );
        for s in &self.stages {
            let _ = writeln!(
                out,
                " {:<12} {:>9.2} {:>9.2} {:>9.1}  {}",
                s.name,
                s.p50_ms,
                s.p95_ms,
                s.budget_ms,
                if s.passes() { "pass" } else { "FAIL" }
            );
        }
        let _ = writeln!(
            out,
            " {}",
            if self.passes() {
                "PASS: within budget"
            } else {
                "FAIL: over budget"
            }
        );
        out
    }
}

/// Errors reading the CSV.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportError {
    /// The file has no header or no rows.
    Empty,
    /// A stage column is missing from the header.
    MissingColumn(&'static str),
    /// A value is not a non-negative number.
    BadValue {
        /// 1-based line number.
        line: usize,
        /// Column name.
        column: String,
    },
    /// A row ends before one of the stage columns.
    ShortRow(usize),
}

impl std::fmt::Display for ReportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "no frames in the file"),
            Self::MissingColumn(c) => write!(f, "column `{c}` is missing from the header"),
            Self::BadValue { line, column } => {
                write!(f, "line {line}: `{column}` is not a number of milliseconds")
            }
            Self::ShortRow(line) => write!(f, "line {line}: a stage column is missing"),
        }
    }
}

/// Builds the report from CSV text.
///
/// # Errors
/// Returns [`ReportError`] if the CSV lacks a stage column, has no rows, or
/// holds a value that is not a non-negative number.
pub fn from_csv(text: &str) -> Result<Report, ReportError> {
    // Excel writes a byte-order mark before the header.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with('#'));
    let (_, header) = lines.next().ok_or(ReportError::Empty)?;
    let names: Vec<&str> = header.split(',').map(str::trim).collect();
    let mut columns = [0usize; STAGES.len()];
    for (slot, stage) in columns.iter_mut().zip(STAGES) {
        *slot = names
            .iter()
            .position(|n| n.eq_ignore_ascii_case(stage.name))
            .ok_or(ReportError::MissingColumn(stage.name))?;
    }

    let mut samples: Vec<Vec<f64>> = vec![Vec::new(); STAGES.len()];
    let mut totals = Vec::new();
    for (index, line) in lines {
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();
        let mut total = 0.0;
        for (i, &col) in columns.iter().enumerate() {
            let raw = fields.get(col).ok_or(ReportError::ShortRow(index + 1))?;
            let value: f64 = raw
                .parse()
                .ok()
                .filter(|v: &f64| v.is_finite() && *v >= 0.0)
                .ok_or_else(|| ReportError::BadValue {
                    line: index + 1,
                    column: STAGES[i].name.to_string(),
                })?;
            samples[i].push(value);
            total += value;
        }
        totals.push(total);
    }
    if totals.is_empty() {
        return Err(ReportError::Empty);
    }

    let mut stages: Vec<StageResult> = STAGES
        .iter()
        .zip(samples)
        .map(|(stage, values)| result(stage.name, stage.budget_ms, values))
        .collect();
    let frames = totals.len();
    stages.push(result("total", TOTAL_BUDGET_MS, totals));
    Ok(Report { frames, stages })
}

fn result(name: &'static str, budget_ms: f64, mut values: Vec<f64>) -> StageResult {
    values.sort_by(f64::total_cmp);
    StageResult {
        name,
        p50_ms: percentile(&values, 50.0),
        p95_ms: percentile(&values, 95.0),
        budget_ms,
    }
}

/// Nearest-rank percentile of sorted `values`.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "capture,encode,transport,reassembly,decode,present";

    fn csv(rows: &[&str]) -> String {
        let mut s = String::from(HEADER);
        for r in rows {
            s.push('\n');
            s.push_str(r);
        }
        s
    }

    #[test]
    fn budget_matches_the_rfc_and_adds_up() {
        let sum: f64 = STAGES.iter().map(|s| s.budget_ms).sum();
        assert!((sum - 34.0).abs() < f64::EPSILON);
        assert!(
            TOTAL_BUDGET_MS <= sum,
            "total budget is tighter than the stages"
        );
    }

    #[test]
    fn a_fast_pipeline_passes() {
        let rows: Vec<String> = (0..100)
            .map(|i| format!("2.0,6.{},0.8,0.3,2.0,1.5", i % 10))
            .collect();
        let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
        let report = from_csv(&csv(&rows)).unwrap();
        assert_eq!(report.frames, 100);
        assert!(report.passes(), "{}", report.render());
        let total = report.stages.last().unwrap();
        assert_eq!(total.name, "total");
        assert!((total.p95_ms - 13.5).abs() < 1e-9, "{}", total.p95_ms);
    }

    #[test]
    fn a_slow_stage_fails_at_p95_only() {
        // 4 % of frames with a 20 ms encode stays under p95; 6 % does not.
        let mut rows: Vec<&str> = vec!["2,6,1,0.3,2,1.5"; 96];
        rows.extend(vec!["2,20,1,0.3,2,1.5"; 4]);
        assert!(from_csv(&csv(&rows)).unwrap().passes());

        let mut rows: Vec<&str> = vec!["2,6,1,0.3,2,1.5"; 94];
        rows.extend(vec!["2,20,1,0.3,2,1.5"; 6]);
        let report = from_csv(&csv(&rows)).unwrap();
        assert!(!report.passes());
        let failed: Vec<&str> = report
            .stages
            .iter()
            .filter(|s| !s.passes())
            .map(|s| s.name)
            .collect();
        assert_eq!(failed, ["encode"]);
        assert!(report.render().contains("FAIL"));
    }

    #[test]
    fn every_stage_in_budget_can_still_fail_the_total() {
        // 4.9 + 7.9 + 7.9 + 1.9 + 6.9 + 3.9 = 33.4 ms > 30 ms.
        let report = from_csv(&csv(&["4.9,7.9,7.9,1.9,6.9,3.9"])).unwrap();
        let failed: Vec<&str> = report
            .stages
            .iter()
            .filter(|s| !s.passes())
            .map(|s| s.name)
            .collect();
        assert_eq!(failed, ["total"]);
    }

    #[test]
    fn columns_in_any_order_with_extras_and_comments() {
        let text =
            "# from a 1080p60 run\nframe,present,decode,reassembly,transport,encode,capture\n\
                    1,1.5,2,0.3,1,6,2\n2,1.5,2,0.3,1,6,2\n";
        let report = from_csv(text).unwrap();
        assert_eq!(report.frames, 2);
        assert!((report.stages[1].p95_ms - 6.0).abs() < f64::EPSILON);
    }

    #[test]
    fn a_byte_order_mark_is_ignored() {
        let text = format!("\u{feff}{}", csv(&["1,2,3,0.1,2,1"]));
        assert_eq!(from_csv(&text).unwrap().frames, 1);
    }

    #[test]
    fn bad_input_is_reported() {
        assert_eq!(from_csv(""), Err(ReportError::Empty));
        assert_eq!(from_csv(HEADER), Err(ReportError::Empty));
        assert_eq!(
            from_csv("capture,encode\n1,2"),
            Err(ReportError::MissingColumn("transport"))
        );
        assert_eq!(
            from_csv(&csv(&["1,2,3,0.1,2,x"])),
            Err(ReportError::BadValue {
                line: 2,
                column: "present".into()
            })
        );
        assert_eq!(
            from_csv(&csv(&["1,2,3,-0.1,2,1"])),
            Err(ReportError::BadValue {
                line: 2,
                column: "reassembly".into()
            })
        );
        assert_eq!(from_csv(&csv(&["1,2,3"])), Err(ReportError::ShortRow(2)));
    }
}
