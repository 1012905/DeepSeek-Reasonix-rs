//! The published rollback index: which releases exist, and which were pulled.
//!
//! The channel manifest (`latest.json`) says what to offer now; the index says
//! what was ever published and where each release's own manifest lives, so the
//! version panel can show history and a withdrawn release can be refused by
//! name. The index carries no asset URLs or signatures: one entry points at that
//! release's own `latest.json`, so a rollback resolves and verifies through
//! exactly the path a forward update does, and no second source of truth for an
//! artifact exists. The document is read under the transport's one JSON body
//! bound (`CATALOG_CAP`, 256 KiB), which is generous for the couple of dozen
//! rows a channel keeps.

use serde::Deserialize;

use crate::updater::manifest::same_version;

/// The rollback index this build reads: a document on the Studio update branch,
/// committed beside [`crate::updater::manifest::CATALOG_URL`] and served raw. The
/// retired `versions.json` name is the reference client's and stays unpublished,
/// so it must answer 404 here as it did on the channel release.
pub const INDEX_URL: &str = "https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/studio-update/studio-versions.json";

/// One published release. `manifest` is that release's own `latest.json`, and
/// `notes` only says its notes asset exists — its bytes are never read here.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct IndexRow {
    pub version: String,
    pub tag: String,
    pub channel: String,
    pub published_at: String,
    pub manifest: String,
    pub notes: String,
}

/// A release the publisher pulled. It keeps the whole row so a restore can put
/// back what was published, and adds why.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct WithdrawnRow {
    #[serde(flatten)]
    pub entry: IndexRow,
    pub reason: String,
    pub withdrawn_at: String,
}

/// The index as published. Newest-first is the publisher's ordering, so nothing
/// here sorts: a reader that re-sorted would hide a channel that published out
/// of order.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Index {
    /// Decoded, never inspected: an old build must still read a newer document,
    /// and a reader that needs to branch on the generation can start here.
    pub schema_version: i64,
    pub updated_at: String,
    pub versions: Vec<IndexRow>,
    pub withdrawn: Vec<WithdrawnRow>,
}

/// An index that cannot be read at all: not JSON, or not the shape a list of
/// releases has. One malformed row is dropped by [`parse`], not an error.
#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("index: {0}")]
    Invalid(String),
}

impl Index {
    /// The row naming `version`, matched as a release identity rather than a
    /// comparison, so a `v`-prefixed spelling finds the same release.
    pub fn entry(&self, version: &str) -> Option<&IndexRow> {
        self.versions
            .iter()
            .find(|row| same_version(&row.version, version))
    }

    /// The withdrawal naming `version`, when the publisher pulled it.
    pub fn is_withdrawn(&self, version: &str) -> Option<&WithdrawnRow> {
        self.withdrawn
            .iter()
            .find(|row| same_version(&row.entry.version, version))
    }
}

/// Reads an index body. A row with no version or no manifest URL is dropped
/// rather than failing the list — one malformed row must not cost every other
/// release. Withdrawal beats listing: a row the publisher left in both places is
/// still not a release anybody may be moved onto.
pub fn parse(body: &[u8]) -> Result<Index, IndexError> {
    let mut index: Index = serde_json::from_slice(body)
        .map_err(|err| IndexError::Invalid(format!("not a versions index: {err}")))?;
    let Index {
        versions,
        withdrawn,
        ..
    } = &mut index;
    versions.retain(|row| {
        !row.version.trim().is_empty()
            && !row.manifest.trim().is_empty()
            && !withdrawn
                .iter()
                .any(|gone| same_version(&gone.entry.version, &row.version))
    });
    Ok(index)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::updater::manifest::CATALOG_URL;
    use crate::updater::transport::validate_url;

    /// The index shares the catalog's branch and host: one channel document per
    /// name, and the retired reference-client name is absent from both.
    #[test]
    fn the_index_shares_the_catalog_branch_and_stays_alone_there() {
        assert_eq!(
            INDEX_URL,
            "https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/studio-update/\
             studio-versions.json"
        );
        let index_root = INDEX_URL
            .strip_suffix("/studio-versions.json")
            .expect("the index is named at its tail");
        assert_eq!(
            index_root,
            CATALOG_URL
                .strip_suffix("/latest.json")
                .expect("the catalog is named at its tail")
        );
        assert!(
            !index_root.contains("releases/download"),
            "the channel is a branch now"
        );
        assert!(
            !INDEX_URL.ends_with("/versions.json"),
            "the Go client's name must not be reachable here"
        );
        validate_url(INDEX_URL, false).expect("the shipped index URL is dialable");
    }

    const ONE: &str = r#"{"version":"0.9.0","tag":"studio-v0.9.0","channel":"stable",
        "publishedAt":"2026-12-01T00:00:00Z",
        "manifest":"https://github.com/1012905/DeepSeek-Reasonix-rs/releases/download/studio-v0.9.0/latest.json"}"#;

    fn index(body: &str) -> Index {
        parse(body.as_bytes()).expect("index parses")
    }

    #[test]
    fn a_row_without_a_version_or_a_manifest_is_dropped_not_fatal() {
        let doc = format!(
            r#"{{"schemaVersion":1,"versions":[{},{{"version":"","manifest":"https://github.com/x/latest.json"}},{{"version":"0.8.0","manifest":"","tag":"studio-v0.8.0"}},{{"version":"0.7.0","manifest":"https://github.com/x/0.7.0/latest.json"}}]}}"#,
            ONE
        );
        let read = index(&doc);
        let kept: Vec<&str> = read
            .versions
            .iter()
            .map(|row| row.version.as_str())
            .collect();
        assert_eq!(
            kept,
            ["0.9.0", "0.7.0"],
            "one malformed row is not every row"
        );
    }

    #[test]
    fn withdrawal_beats_listing_however_the_publisher_left_the_document() {
        let doc = r#"{"schemaVersion":1,
            "versions":[{"version":"0.9.0","manifest":"https://github.com/x/0.9.0/latest.json"},
                        {"version":"0.8.0","manifest":"https://github.com/x/0.8.0/latest.json"}],
            "withdrawn":[{"version":"v0.9.0","manifest":"https://github.com/x/0.9.0/latest.json",
                          "reason":"broken installer","withdrawnAt":"2026-12-02T00:00:00Z"}]}"#;
        let read = index(doc);
        assert_eq!(
            read.versions
                .iter()
                .map(|row| row.version.as_str())
                .collect::<Vec<_>>(),
            ["0.8.0"],
            "a withdrawn release is never offered, and the leading v is the same release"
        );
        let gone = read.is_withdrawn("0.9.0").expect("the withdrawal is named");
        assert_eq!(gone.reason, "broken installer");
        assert_eq!(gone.withdrawn_at, "2026-12-02T00:00:00Z");
        assert!(read.is_withdrawn("0.8.0").is_none());
    }

    #[test]
    fn an_unknown_generation_still_reads_and_the_publishers_order_survives() {
        let doc = r#"{"schemaVersion":9,"updatedAt":"2026-12-09T00:00:00Z","versions":[
            {"version":"0.7.0","manifest":"https://github.com/x/0.7.0/latest.json"},
            {"version":"0.9.0","manifest":"https://github.com/x/0.9.0/latest.json","notes":"https://github.com/x/notes.md"}]}"#;
        let read = index(doc);
        assert_eq!(read.schema_version, 9);
        assert_eq!(read.updated_at, "2026-12-09T00:00:00Z");
        assert_eq!(
            read.versions
                .iter()
                .map(|row| row.version.as_str())
                .collect::<Vec<_>>(),
            ["0.7.0", "0.9.0"],
            "newest-first is the publisher's job"
        );
        assert_eq!(read.versions[1].notes, "https://github.com/x/notes.md");
        assert!(
            read.versions[0].notes.is_empty(),
            "no notes asset, no field"
        );
    }

    #[test]
    fn a_missing_withdrawn_key_is_absent_not_empty_and_a_body_that_is_not_a_list_is_read_as_none() {
        let read = index(&format!(r#"{{"schemaVersion":1,"versions":[{}]}}"#, ONE));
        assert!(read.withdrawn.is_empty());
        assert!(read.is_withdrawn("0.9.0").is_none());
        assert!(parse(b"[1,2,3]").is_err(), "not the shape of an index");
        assert!(parse(b"").is_err(), "a truncated body names nothing");
    }

    #[test]
    fn the_entry_lookup_reads_a_spelling_the_tag_and_the_manifest_disagree_about() {
        let read = index(&format!(r#"{{"schemaVersion":1,"versions":[{}]}}"#, ONE));
        assert_eq!(
            read.entry(" v0.9.0 ").expect("same release").tag,
            "studio-v0.9.0"
        );
        assert!(
            read.entry("0.9.1").is_none(),
            "another release is not this one"
        );
    }
}
