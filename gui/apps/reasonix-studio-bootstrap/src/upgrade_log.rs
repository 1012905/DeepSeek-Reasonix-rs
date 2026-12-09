//! Append-only upgrade record written after the cleanup decision.
//!
//! The log carries counts and paths only; session content, config bodies, and
//! secrets are never written here. One JSON object per line under the data
//! root (`~/.reasonix-rs/upgrade.log`).

use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpgradeRecord {
    pub timestamp: String,
    pub old_versions: Vec<String>,
    pub new_version: String,
    pub imported: usize,
    pub backup_path: String,
    pub freed_bytes: u64,
    pub backup_deleted: bool,
    pub keep_reason: Option<String>,
}

/// Appends one record, creating the log and its parent directory if needed.
pub fn append_record(log_path: &Path, record: &UpgradeRecord) -> std::io::Result<()> {
    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let line = encode(record);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;
    use std::io::Write;
    writeln!(file, "{line}")
}

fn encode(record: &UpgradeRecord) -> String {
    let old = record
        .old_versions
        .iter()
        .map(|v| escape(v))
        .collect::<Vec<_>>()
        .join(", ");
    let reason = record
        .keep_reason
        .as_ref()
        .map(|r| format!(", \"keep_reason\": {}", escape(r)))
        .unwrap_or_else(|| ", \"keep_reason\": null".to_string());
    format!(
        "{{ \"timestamp\": {}, \"old_versions\": [{}], \"new_version\": {}, \
         \"imported\": {}, \"backup_path\": {}, \"freed_bytes\": {}, \
         \"backup_deleted\": {}{reason} }}",
        escape(&record.timestamp),
        old,
        escape(&record.new_version),
        record.imported,
        escape(&record.backup_path),
        record.freed_bytes,
        record.backup_deleted,
    )
}

fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_round_trips_through_one_log_line() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let log = tmp.path().join("upgrade.log");
        let record = UpgradeRecord {
            timestamp: "2026-12-06T10:00:00Z".to_string(),
            old_versions: vec!["Reasonix Studio 0.9.0".to_string()],
            new_version: "0.10.0".to_string(),
            imported: 4,
            backup_path: "C:/u/.reasonix-rs/backup-20261206-100000".to_string(),
            freed_bytes: 2048,
            backup_deleted: true,
            keep_reason: None,
        };
        append_record(&log, &record).expect("append record");
        let raw = std::fs::read_to_string(&log).expect("read log");
        assert!(raw.contains("\"imported\": 4"));
        assert!(raw.contains("\"backup_deleted\": true"));
        assert!(raw.contains("Reasonix Studio 0.9.0"));
        assert!(!raw.contains("session"));
    }

    #[test]
    fn kept_backup_records_the_reason() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let log = tmp.path().join("upgrade.log");
        let record = UpgradeRecord {
            timestamp: "2026-12-06T10:00:00Z".to_string(),
            old_versions: Vec::new(),
            new_version: "0.10.0".to_string(),
            imported: 0,
            backup_path: "C:/u/.reasonix-rs/backup-x".to_string(),
            freed_bytes: 0,
            backup_deleted: false,
            keep_reason: Some("import reported failures".to_string()),
        };
        append_record(&log, &record).expect("append record");
        let raw = std::fs::read_to_string(&log).expect("read log");
        assert!(raw.contains("\"backup_deleted\": false"));
        assert!(raw.contains("import reported failures"));
    }
}
