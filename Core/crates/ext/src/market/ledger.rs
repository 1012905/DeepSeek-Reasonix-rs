//! Which market installs this machine still has on disk (Go
//! `internal/ext/market/ledger.go`, read side only).
//!
//! The install ledger is the market's own record of what it put where. A browse
//! answer joins it so the shell can mark an entry installed, and a plan reads it
//! to tell an update from a first install. Presence is checked, not trusted: a
//! record whose files were removed elsewhere stops counting, with nobody told.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// One thing an install left behind. `target` is a path for a skill or a plugin;
/// for an MCP server it is the config file that lists `name` (Go
/// `market.Installed`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Installed {
    pub kind: String,
    pub name: String,
    pub target: String,
}

/// One market install: which approved version, pinned to which digest, and what
/// it put on disk (Go `market.Record`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Record {
    pub slug: String,
    pub kind: String,
    pub version: String,
    pub content_hash: String,
    /// Pinned to the confirmed preview's digest rather than a reviewer's.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub unreviewed: bool,
    #[serde(deserialize_with = "super::null_to_vec", default)]
    pub items: Vec<Installed>,
    pub at: String,
}

/// The whole ledger file, as one record per installed slug.
#[derive(Debug, Default, Deserialize)]
struct Ledger {
    #[serde(deserialize_with = "super::null_to_vec", default)]
    records: Vec<Record>,
}

/// Where the ledger lives under a home root (Go `ledgerPath`).
pub fn ledger_path(home: &Path) -> PathBuf {
    home.join("market").join("installed.json")
}

/// Which config files still list a plugin, so an MCP install's presence is a
/// question about content rather than about a path. `reasonix-config` owns that
/// read and this crate may not reach it, so the caller supplies it.
pub trait PluginProbe: Send + Sync {
    /// Whether `target` — a config file, not a capability directory — still lists
    /// the plugin named `name`.
    fn lists(&self, target: &str, name: &str) -> bool;
}

/// Answers which slugs are installed now: a record whose every item is still
/// where the install put it. An unreadable or malformed ledger answers "nothing",
/// because a browse page must still open over it (Go `InstalledRecords`).
///
/// A record with no items is not installed: that is a ledger write that stopped
/// before it recorded anything.
pub fn installed_records(
    home: &Path,
    plugins: Option<&dyn PluginProbe>,
) -> BTreeMap<String, Record> {
    let mut out = BTreeMap::new();
    let Ok(raw) = std::fs::read(ledger_path(home)) else {
        return out;
    };
    let Ok(ledger) = serde_json::from_slice::<Ledger>(&raw) else {
        return out;
    };
    for record in ledger.records {
        if record.items.is_empty() {
            continue;
        }
        if record.items.iter().all(|item| present(item, plugins)) {
            out.insert(record.slug.clone(), record);
        }
    }
    out
}

/// One item is present when what it points at still exists. An MCP item with no
/// probe is treated as absent: the answer that needs a config read cannot be
/// made up here, and "installed" is a claim, not a default.
fn present(item: &Installed, plugins: Option<&dyn PluginProbe>) -> bool {
    if item.target.is_empty() {
        return false;
    }
    if item.kind != "mcp" {
        return std::fs::symlink_metadata(&item.target).is_ok();
    }
    plugins.is_some_and(|probe| probe.lists(&item.target, &item.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Listing(Vec<String>);

    impl PluginProbe for Listing {
        fn lists(&self, target: &str, name: &str) -> bool {
            target.ends_with("config.json") && self.0.iter().any(|p| p == name)
        }
    }

    fn item(kind: &str, name: &str, target: &str) -> Installed {
        Installed {
            kind: kind.to_owned(),
            name: name.to_owned(),
            target: target.to_owned(),
        }
    }

    fn write_ledger(home: &Path, records: serde_json::Value) {
        std::fs::create_dir_all(home.join("market")).expect("dir");
        std::fs::write(
            ledger_path(home),
            serde_json::to_vec(&serde_json::json!({ "records": records })).expect("json"),
        )
        .expect("ledger");
    }

    #[test]
    fn a_record_counts_only_while_every_item_is_still_there() {
        let dir = tempfile::tempdir().expect("scratch");
        let held = dir.path().join("skills").join("pdf");
        std::fs::create_dir_all(&held).expect("skill dir");
        let missing = dir.path().join("skills").join("gone");
        write_ledger(
            dir.path(),
            serde_json::json!([
                {
                    "slug": "acme/pdf", "kind": "skill", "version": "1.2.3",
                    "contentHash": "sha256:aaa", "items": [
                        {"kind": "skill", "name": "pdf", "target": held.to_string_lossy()}
                    ],
                    "at": "2026-01-02T03:04:05Z"
                },
                {
                    "slug": "acme/lost", "kind": "skill", "version": "1.0.0",
                    "contentHash": "sha256:bbb", "unreviewed": true, "items": [
                        {"kind": "skill", "name": "gone", "target": missing.to_string_lossy()}
                    ],
                    "at": "2026-01-02T03:04:05Z"
                }
            ]),
        );
        let records = installed_records(dir.path(), None);
        assert_eq!(
            records.keys().cloned().collect::<Vec<_>>(),
            vec!["acme/pdf"]
        );
        let record = &records["acme/pdf"];
        assert_eq!(record.content_hash, "sha256:aaa");
        assert!(!record.unreviewed);

        std::fs::remove_dir_all(&held).expect("removed elsewhere");
        assert!(
            installed_records(dir.path(), None).is_empty(),
            "a package deleted outside the market stops being installed"
        );
    }

    #[test]
    fn an_empty_item_list_and_an_unreadable_ledger_answer_nothing() {
        let dir = tempfile::tempdir().expect("scratch");
        write_ledger(
            dir.path(),
            serde_json::json!([
                {"slug": "acme/half", "kind": "skill", "version": "1.0.0", "items": [], "at": ""}
            ]),
        );
        assert!(installed_records(dir.path(), None).is_empty());

        write_ledger(dir.path(), serde_json::json!(null));
        assert!(
            installed_records(dir.path(), None).is_empty(),
            "`records: null` is the writer's empty, not a broken file"
        );

        let broken = tempfile::tempdir().expect("scratch");
        std::fs::create_dir_all(broken.path().join("market")).expect("dir");
        std::fs::write(ledger_path(broken.path()), b"{ not json").expect("write");
        assert!(installed_records(broken.path(), None).is_empty());
        assert!(
            installed_records(tempfile::tempdir().expect("scratch").path(), None).is_empty(),
            "no ledger file is the same answer as an empty one"
        );
    }

    #[test]
    fn an_mcp_item_is_present_when_the_config_still_lists_it() {
        let dir = tempfile::tempdir().expect("scratch");
        let config = dir.path().join("config.json");
        std::fs::write(&config, b"{}").expect("fixture");
        let record = serde_json::json!([
            {
                "slug": "acme/serve", "kind": "mcp", "version": "2.0.0",
                "contentHash": "sha256:ccc", "items": [
                    {"kind": "mcp", "name": "acme-serve", "target": config.to_string_lossy()}
                ],
                "at": "2026-01-02T03:04:05Z"
            }
        ]);
        write_ledger(dir.path(), record);
        assert!(
            installed_records(dir.path(), None).is_empty(),
            "without the config read this side cannot claim an MCP install"
        );
        let probe = Listing(vec!["acme-serve".to_owned()]);
        assert!(installed_records(dir.path(), Some(&probe)).contains_key("acme/serve"));

        let renamed = Listing(vec!["something-else".to_owned()]);
        assert!(
            installed_records(dir.path(), Some(&renamed)).is_empty(),
            "the file existing is not the plugin still being listed"
        );
    }

    #[test]
    fn the_ledger_names_are_the_ones_the_record_is_written_with() {
        let record = Record {
            slug: "acme/pdf".to_owned(),
            kind: "skill".to_owned(),
            version: "1.2.3".to_owned(),
            content_hash: "sha256:aaa".to_owned(),
            unreviewed: false,
            items: vec![item("skill", "pdf", "/home/.reasonix/skills/pdf")],
            at: "2026-01-02T03:04:05Z".to_owned(),
        };
        let value: serde_json::Value = serde_json::to_value(&record).expect("json");
        let names = |value: &serde_json::Value| -> Vec<String> {
            value.as_object().expect("object").keys().cloned().collect()
        };
        assert_eq!(
            names(&value),
            ["at", "contentHash", "items", "kind", "slug", "version"],
            "`unreviewed` is omitted when it is false, as Go's omitempty does"
        );
        let item = serde_json::to_value(&record.items[0]).expect("json");
        assert_eq!(names(&item), ["kind", "name", "target"]);
    }
}
