//! Sensitive-crate coverage gate (audit B3).
//!
//! The retired Go `covergate` left the Rust coverage follow-up for the safety,
//! platform and ext crates unrecorded. This gate records a per-crate line
//! coverage floor in `xtask/coverage-baseline.json` and fails when a measured
//! crate drops below it. The report is an LCOV export produced by
//! `cargo llvm-cov --lcov`; the gate itself parses the line-based format and
//! carries no JSON parsing dependency.

use std::collections::BTreeMap;
use std::fs;
use std::process::ExitCode;

use crate::manifest::repo_root;

const BASELINE: &str = "xtask/coverage-baseline.json";
const DEFAULT_REPORT: &str = "target/llvm-cov/lcov.info";

/// One baseline entry: crate name, source subtree the report files live under,
/// and the floor line-coverage percent the gate must not go below.
#[derive(Debug, Clone, PartialEq)]
pub struct BaselineEntry {
    pub path: String,
    pub line_pct: f64,
}

/// Per-crate aggregated measurement from an LCOV report.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Measurement {
    pub total: u64,
    pub covered: u64,
}

impl Measurement {
    pub fn line_pct(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            100.0 * self.covered as f64 / self.total as f64
        }
    }
}

/// Parse an LCOV report into per-source-file measurements.
pub fn parse_lcov(report: &str) -> BTreeMap<String, Measurement> {
    let mut files: BTreeMap<String, Measurement> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in report.lines() {
        let line = line.trim();
        match line.split_once(':') {
            Some(("SF", path)) => {
                current = Some(path.replace("\\", "/"));
            }
            Some(("DA", hits)) => {
                let Some(file) = current.clone() else {
                    continue;
                };
                let mut parts = hits.split(',');
                let _line: Option<&str> = parts.next();
                let Some(hits) = parts.next().and_then(|h| h.trim().parse::<u64>().ok()) else {
                    continue;
                };
                let entry = files.entry(file).or_default();
                entry.total += 1;
                if hits > 0 {
                    entry.covered += 1;
                }
            }
            Some(("end_of_record", "")) => {
                current = None;
            }
            _ => {}
        }
    }
    files
}

/// Aggregate file measurements onto the baseline crate subtrees.
pub fn aggregate(files: &BTreeMap<String, Measurement>, path: &str) -> Measurement {
    let needle = format!("/{path}/");
    let mut total = 0;
    let mut covered = 0;
    for (file, measurement) in files {
        if file.contains(&needle) {
            total += measurement.total;
            covered += measurement.covered;
        }
    }
    Measurement { total, covered }
}

/// Evaluate baseline against measurements; one message per drifted crate.
pub fn evaluate(
    baseline: &BTreeMap<String, BaselineEntry>,
    files: &BTreeMap<String, Measurement>,
) -> Vec<String> {
    let mut violations = Vec::new();
    for (crate_name, entry) in baseline {
        let measurement = aggregate(files, &entry.path);
        if measurement.total == 0 {
            violations.push(format!(
                "{crate_name}: no covered lines found in report for {}",
                entry.path
            ));
            continue;
        }
        let pct = measurement.line_pct();
        if pct < entry.line_pct - 0.01 {
            violations.push(format!(
                "{crate_name}: line coverage {pct:.2}% is below the baseline floor {:.2}%",
                entry.line_pct
            ));
        }
    }
    violations
}

fn load_baseline(text: &str) -> BTreeMap<String, BaselineEntry> {
    let mut baseline = BTreeMap::new();
    // Minimal extraction from the checked-in baseline object: each crate block
    // carries a `"path"` and a `"line_pct"`. The baseline is a hand-maintained
    // contract, so loose JSON scanning matches the rest of the xtask parsers.
    let mut blocks = text.split("\"crates\"").nth(1).unwrap_or(text);
    while let Some(name_at) = blocks.find('"') {
        let rest = &blocks[name_at + 1..];
        let Some(name_end) = rest.find('"') else {
            break;
        };
        let name = &rest[..name_end];
        let after = &rest[name_end + 1..];
        let block_end = after.find('}').unwrap_or(after.len());
        let block = &after[..block_end];
        let path = quoted(block, "path");
        let line_pct = number(block, "line_pct");
        if let (Some(path), Some(line_pct)) = (path, line_pct) {
            baseline.insert(name.to_string(), BaselineEntry { path, line_pct });
        }
        blocks = &after[block_end..];
    }
    baseline
}

fn quoted(block: &str, key: &str) -> Option<String> {
    let at = block.find(key)?;
    let rest = &block[at + key.len()..];
    // Skip the key's closing quote, colon and space to reach the value opener.
    let after_key = rest
        .trim_start_matches('"')
        .trim_start_matches(':')
        .trim_start();
    let quote = after_key.find('"')?;
    let value = &after_key[quote + 1..];
    let end = value.find('"')?;
    Some(value[..end].to_string())
}

fn number(block: &str, key: &str) -> Option<f64> {
    let at = block.find(key)?;
    let rest = &block[at + key.len()..];
    let after_eq = rest.find([':', '='])?;
    let rest = &rest[after_eq + 1..];
    let digits: String = rest
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    digits.parse().ok()
}

pub fn run(args: &[String]) -> ExitCode {
    let root = repo_root();

    let report_path = args
        .windows(2)
        .find(|w| w[0] == "--report")
        .map(|w| w[1].clone())
        .unwrap_or_else(|| DEFAULT_REPORT.to_string());

    let baseline_text = match fs::read_to_string(root.join(BASELINE)) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("xtask coverage: cannot read {BASELINE}: {err}");
            return ExitCode::FAILURE;
        }
    };
    let baseline = load_baseline(&baseline_text);

    let report_text = match fs::read_to_string(root.join(&report_path)) {
        Ok(text) => text,
        Err(err) => {
            eprintln!(
                "xtask coverage: cannot read report {report_path}: {err}; \
                 produce it with: cargo llvm-cov --lcov --output-path {report_path} \
                 --package reasonix-safety --package reasonix-platform --package reasonix-ext"
            );
            return ExitCode::FAILURE;
        }
    };
    let files = parse_lcov(&report_text);
    let violations = evaluate(&baseline, &files);

    if !violations.is_empty() {
        for violation in &violations {
            eprintln!("xtask coverage: {violation}");
        }
        eprintln!(
            "xtask coverage: FAILED; do not lower the baseline floor without removing the follow-up"
        );
        return ExitCode::FAILURE;
    }

    for (crate_name, entry) in &baseline {
        let measurement = aggregate(&files, &entry.path);
        println!(
            "xtask coverage: {crate_name} {:.2}% (floor {:.2}%, {} lines)",
            measurement.line_pct(),
            entry.line_pct,
            measurement.total
        );
    }
    println!("xtask coverage: OK");
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_lcov() -> &'static str {
        "\
SF:/repo/core/crates/safety/src/sandbox.rs
DA:1,1
DA:2,0
DA:3,1
end_of_record
SF:/repo/core/crates/platform/src/config.rs
DA:1,1
DA:2,1
end_of_record
SF:/repo/core/crates/ext/src/adapters.rs
DA:1,0
end_of_record"
    }

    #[test]
    fn parse_lcov_counts_hits_per_file() {
        let files = parse_lcov(sample_lcov());
        let safety = files
            .get("/repo/core/crates/safety/src/sandbox.rs")
            .unwrap();
        assert_eq!(safety.total, 3);
        assert_eq!(safety.covered, 2);
        assert!((safety.line_pct() - 2.0 / 3.0 * 100.0).abs() < 1e-9);
    }

    #[test]
    fn aggregate_groups_by_subtree() {
        let files = parse_lcov(sample_lcov());
        let platform = aggregate(&files, "core/crates/platform/src");
        assert_eq!(platform.total, 2);
        assert_eq!(platform.covered, 2);
    }

    #[test]
    fn evaluate_fails_below_floor_and_passes_above() {
        let mut baseline = BTreeMap::new();
        baseline.insert(
            "reasonix-safety".to_string(),
            BaselineEntry {
                path: "core/crates/safety/src".to_string(),
                line_pct: 90.0,
            },
        );
        baseline.insert(
            "reasonix-platform".to_string(),
            BaselineEntry {
                path: "core/crates/platform/src".to_string(),
                line_pct: 50.0,
            },
        );
        let files = parse_lcov(sample_lcov());
        let violations = evaluate(&baseline, &files);
        assert_eq!(violations.len(), 1);
        assert!(violations[0].contains("reasonix-safety"));
    }

    #[test]
    fn evaluate_flags_missing_crate_data() {
        let mut baseline = BTreeMap::new();
        baseline.insert(
            "reasonix-ext".to_string(),
            BaselineEntry {
                path: "core/crates/ext/src".to_string(),
                line_pct: 50.0,
            },
        );
        let files = BTreeMap::new();
        let violations = evaluate(&baseline, &files);
        assert!(violations[0].contains("no covered lines"));
    }
}
