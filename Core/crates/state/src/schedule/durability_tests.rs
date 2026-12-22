//! Ported from Go `internal/state/schedule/durability_test.go`.

use std::panic::{self, AssertUnwindSafe};
use std::path::Path;

use chrono::Duration;
use reasonix_core::fileutil;

use super::support::{every_req, fixture, must_create, slot_n};
use super::{Error, MAX_MANIFEST_BYTES, Policy, SCHEMA_VERSION, digest};

fn manifest(f: &super::support::Fixture) -> std::path::PathBuf {
    f.dir.join("schedules.json")
}

#[test]
fn newer_schema_loads_read_only() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    let path = manifest(&f);
    let data = std::fs::read_to_string(&path).unwrap();
    let future = data.replace("\"schemaVersion\":1", "\"schemaVersion\":99");
    assert_ne!(future, data, "the manifest names its schema");
    std::fs::write(&path, &future).unwrap();
    let (m, readonly) = f.store.snapshot().unwrap();
    assert!(readonly);
    assert_eq!(m.schedules.len(), 1);
    f.clock.advance(Duration::hours(1));
    assert!(
        matches!(
            f.store.claim(&p, &sc.id, slot_n(&sc, 1)),
            Err(Error::SchemaReadonly)
        ),
        "a claim must not write a newer manifest"
    );
    assert!(matches!(
        f.store.create(&p, every_req()),
        Err(Error::SchemaReadonly)
    ));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        future,
        "a newer manifest must be left byte-for-byte alone"
    );
}

#[test]
fn corrupt_manifest_is_quarantined_and_pauses_all() {
    let oversize = " ".repeat(MAX_MANIFEST_BYTES + 1);
    let cases = [
        ("garbage", "{not json"),
        ("no version", r#"{"schedules":[]}"#),
        ("truncated", r#"{"schemaVersion":1,"schedules":[{"id":}"#),
        ("oversize body", oversize.as_str()),
    ];
    for (name, content) in cases {
        let f = fixture();
        std::fs::write(manifest(&f), content).unwrap();
        let (m, readonly) = f.store.snapshot().unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(!readonly, "{name}");
        assert!(
            m.paused_all,
            "{name}: a corrupt manifest must pause the machine"
        );
        assert_eq!(m.paused_reason.as_str(), "corrupt", "{name}");
        assert_eq!(m.revision, 1, "{name}");
        let kept = std::fs::read_dir(f.dir.join("quarantine")).unwrap().count();
        assert_eq!(kept, 1, "{name}: the corrupt file must be kept aside");
        let err = f.store.claim(&Policy::default(), "sch_x", f.clock.now());
        assert!(
            matches!(err, Err(Error::NotFound) | Err(Error::PausedAll { .. })),
            "{name}: got {err:?}"
        );
        f.store.set_paused_all(false).unwrap();
        let (m, _) = f.store.snapshot().unwrap();
        assert!(
            !m.paused_all,
            "{name}: a person can lift the corruption pause"
        );
    }
}

#[test]
fn crash_during_write_leaves_previous_manifest() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    f.clock.advance(Duration::hours(1));
    let path = manifest(&f);
    let before = std::fs::read(&path).unwrap();
    let prefix = f.dir.to_string_lossy().to_string();
    // Scoped to this fixture's directory, so the process-wide hook cannot reach
    // another test's durable write.
    fileutil::set_crash_point(Some(Box::new(move |op: &str, target: &str| {
        if target.starts_with(&prefix) {
            panic!("injected crash during {op}");
        }
    })));
    let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
        let _ = f.store.claim(&p, &sc.id, slot_n(&sc, 1));
    }));
    fileutil::set_crash_point(None);
    assert!(outcome.is_err(), "the injected crash must fire");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "an interrupted write must leave the previous manifest intact"
    );
    std::fs::write(f.dir.join("schedules.json.tmp-torn"), "{").unwrap();
    std::fs::write(f.dir.join(".atomic-leftover.tmp"), "{").unwrap();
    let st = f.reopen();
    st.claim(&p, &sc.id, slot_n(&sc, 1))
        .expect("a slot that never committed is still claimable");
    assert!(
        matches!(
            st.claim(&p, &sc.id, slot_n(&sc, 1)),
            Err(Error::AlreadyClaimed)
        ),
        "a committed claim must not repeat"
    );
}

#[test]
fn manifest_revisions_advance_and_stay_private() {
    let f = fixture();
    let p = Policy::default();
    must_create(&f, &p, every_req());
    must_create(&f, &p, every_req());
    let path = manifest(&f);
    assert!(path.is_file());
    let (m, _) = f.store.snapshot().unwrap();
    assert_eq!(m.revision, 2);
    assert_eq!(m.schema_version, SCHEMA_VERSION);
    assert_private(&path);
}

#[cfg(unix)]
fn assert_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "manifest mode {mode:o}");
    let dir = std::fs::metadata(path.parent().unwrap())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(dir & 0o077, 0, "store directory mode {dir:o}");
}

/// Windows has no POSIX group/other bits; the ACL a private directory inherits is
/// `reasonix-platform`'s to probe, which is out of this lane.
#[cfg(not(unix))]
fn assert_private(path: &Path) {
    assert!(path.is_file());
}

/// Go writes an unknown status verbatim, and a store that quarantined on one would
/// pause every schedule on the machine.
#[test]
fn a_state_this_build_does_not_know_survives_the_load() {
    const GO_WRITTEN: &str = r#"{"schemaVersion":1,"revision":7,"schedules":[{"id":"sch_deadbeef","label":"nightly","trigger":{"kind":"every","everySec":3600,"anchor":"2026-10-01T00:00:00Z"},"target":{"workspace":"/tmp/work/repo"},"prompt":"summarize","model":{"provider":"deepseek","model":"deepseek-chat"},"grant":{"tools":["read_file"]},"budget":{"perRunTokens":250000,"perRunWallSec":900,"perRunSteps":40,"maxRunsPerDay":4,"lifetimeTokens":3000000},"confirmed":{"at":"2026-10-01T00:00:00Z","by":"human-frontend","digest":"deadbeef"},"status":"unknown-future-state","createdAt":"2026-10-01T00:00:00.500Z","expiresAt":"2026-12-01T00:00:00Z","updatedAt":""}],"runs":[{"triggerId":"sch_deadbeef/1","scheduleId":"sch_deadbeef","slotAt":"2026-10-01T01:00:00Z","claimedAt":"2026-10-01T01:00:00Z","state":"skipped","skipReason":"missed","chargedTokens":0,"perRunCap":0}]}"#;
    let f = fixture();
    std::fs::write(manifest(&f), GO_WRITTEN).unwrap();
    let (m, readonly) = f.store.snapshot().unwrap();
    assert!(!readonly);
    assert_eq!(m.revision, 7);
    let sc = &m.schedules[0];
    assert_eq!(sc.status.as_str(), "unknown-future-state");
    assert_eq!(
        sc.updated_at,
        super::wire::zero_time(),
        "an empty time is Go's zero"
    );
    assert_eq!(m.runs[0].state.as_str(), "skipped");
    assert_eq!(m.runs[0].skip_reason, "missed");
    f.clock.advance(Duration::hours(1));
    let err = f
        .store
        .claim(&Policy::default(), &sc.id, slot_n(sc, 1))
        .unwrap_err();
    assert!(
        matches!(err, Error::DigestMismatch | Error::NotActive { .. }),
        "got {err}"
    );
    assert_eq!(
        std::fs::read_to_string(manifest(&f)).unwrap(),
        GO_WRITTEN,
        "a refusal writes nothing"
    );
}

#[test]
fn digest_survives_a_manifest_round_trip() {
    let f = fixture();
    let p = Policy::default();
    let sc = must_create(&f, &p, every_req());
    f.clock.advance(Duration::hours(3));
    let st = f.reopen();
    let (m, _) = st.snapshot().unwrap();
    let stored = &m.schedules[0];
    assert_eq!(stored.id, sc.id);
    assert_eq!(
        stored.confirmed.digest,
        digest(stored),
        "the stored record must re-digest to what was agreed to"
    );
    st.claim(&p, &sc.id, slot_n(stored, 3))
        .expect("a restarted store claims on the stored digest");
}
