//! The market read side's field set, held to what the Studio shell parses
//! (`GUI/desktop-tauri/src/port/market.ts`) and to the names Go writes. Prose is
//! not parity: the names, the null-vs-absent rules, and the two cache causes are.

use std::collections::BTreeSet;
use std::path::Path;

use reasonix_ext::market::{CacheNote, Detail, Installed, Package, Page, Record, Version};
use serde_json::Value;

/// Every key an answer carries, so a rename on one side fails here.
fn keys(value: &Value) -> BTreeSet<String> {
    value
        .as_object()
        .expect("an answer object")
        .keys()
        .cloned()
        .collect()
}

fn expect_keys(value: &Value, wanted: &[&str]) {
    let got = keys(value);
    let want: BTreeSet<String> = wanted.iter().map(|k| (*k).to_owned()).collect();
    assert_eq!(got, want, "unexpected field set in {value}");
}

fn package() -> Package {
    Package {
        kind: "skill".to_owned(),
        handle: "acme".to_owned(),
        name: "pdf-tools".to_owned(),
        slug: "acme/pdf-tools".to_owned(),
        summary: "Work with PDFs".to_owned(),
        description: String::new(),
        homepage: String::new(),
        repo_url: String::new(),
        tags: vec!["pdf".to_owned()],
        latest_version: "1.2.3".to_owned(),
        install_count: 12,
        star_count: 3,
        up_count: 2,
        down_count: 0,
        approval_rate: None,
        score: 0.5,
        verified: false,
        status: "active".to_owned(),
        updated_at: "2026-01-02T03:04:05Z".to_owned(),
        pinned: None,
    }
}

#[test]
fn a_listed_package_carries_every_name_the_shell_reads() {
    let value = serde_json::to_value(package()).expect("json");
    expect_keys(
        &value,
        &[
            "kind",
            "handle",
            "name",
            "slug",
            "summary",
            "description",
            "homepage",
            "repoUrl",
            "tags",
            "latestVersion",
            "installCount",
            "starCount",
            "upCount",
            "downCount",
            "approvalRate",
            "score",
            "verified",
            "status",
            "updatedAt",
        ],
    );
    assert_eq!(
        value["approvalRate"],
        Value::Null,
        "an unvoted package answers null, which is not zero approval"
    );
    assert!(
        value.get("pinned").is_none(),
        "a registry that did not say leaves the key absent, not false"
    );

    let pinned = Package {
        pinned: Some(true),
        ..package()
    };
    let value = serde_json::to_value(pinned).expect("json");
    assert_eq!(value["pinned"], Value::Bool(true));
}

#[test]
fn an_approved_version_row_and_a_cache_note_use_the_mirror_names() {
    let version = Version {
        version: "1.2.3".to_owned(),
        source: "https://github.com/acme/pdf-tools".to_owned(),
        content_hash: "sha256:aaa".to_owned(),
        risk_level: "medium".to_owned(),
        created_at: "2026-01-02T03:04:05Z".to_owned(),
    };
    expect_keys(
        &serde_json::to_value(version).expect("json"),
        &["version", "source", "contentHash", "riskLevel", "createdAt"],
    );

    let note = CacheNote {
        cached_at: "2026-01-02T03:04:05Z".to_owned(),
        cause: "unreachable".to_owned(),
    };
    expect_keys(
        &serde_json::to_value(note).expect("json"),
        &["cachedAt", "cause"],
    );
}

#[test]
fn a_page_and_an_entry_mark_the_copy_the_registry_could_not_answer() {
    let page = Page {
        packages: vec![package()],
        limit: 24,
        offset: 0,
        cache: None,
    };
    expect_keys(
        &serde_json::to_value(&page).expect("json"),
        &["packages", "limit", "offset"],
    );
    let marked = Page {
        cache: Some(CacheNote {
            cached_at: "2026-01-02T03:04:05Z".to_owned(),
            cause: "bad_response".to_owned(),
        }),
        ..page.clone()
    };
    expect_keys(
        &serde_json::to_value(marked).expect("json"),
        &["packages", "limit", "offset", "cache"],
    );

    let detail = Detail {
        package: package(),
        approved: None,
        cache: None,
    };
    // `pinned` and `installed` in the shell's `MarketDetail` are the route
    // layer's join of the package's own word and the install ledger, not fields
    // of the registry answer, so this side sends neither.
    expect_keys(
        &serde_json::to_value(&detail).expect("json"),
        &["package", "approved"],
    );
    assert_eq!(
        serde_json::to_value(&detail).expect("json")["approved"],
        Value::Null,
        "no approved row answers null, so the shell can say the pin is missing"
    );
}

#[test]
fn an_install_record_is_read_under_the_names_the_ledger_is_written_with() {
    let item = Installed {
        kind: "skill".to_owned(),
        name: "pdf".to_owned(),
        target: Path::new("/home/.reasonix/skills/pdf")
            .display()
            .to_string(),
    };
    expect_keys(
        &serde_json::to_value(&item).expect("json"),
        &["kind", "name", "target"],
    );
    let record = Record {
        slug: "acme/pdf".to_owned(),
        kind: "skill".to_owned(),
        version: "1.2.3".to_owned(),
        content_hash: "sha256:aaa".to_owned(),
        unreviewed: false,
        items: vec![item],
        at: "2026-01-02T03:04:05Z".to_owned(),
    };
    expect_keys(
        &serde_json::to_value(&record).expect("json"),
        &["slug", "kind", "version", "contentHash", "items", "at"],
    );
    let unreviewed = Record {
        unreviewed: true,
        ..record
    };
    assert_eq!(
        serde_json::to_value(unreviewed).expect("json")["unreviewed"],
        Value::Bool(true)
    );
}
