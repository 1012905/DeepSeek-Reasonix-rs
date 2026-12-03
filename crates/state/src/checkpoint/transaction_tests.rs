use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::sessionstore::eventlog::record::CreatedAt;

use super::transaction_test_support::*;
use super::*;

fn commit(
    fixture: &Fixture,
    plan_id: &str,
    forward: &[u8],
) -> Result<RewindResult, TransactionError> {
    fixture.store.commit_rewind(plan_id, 7, forward, None, None)
}

fn prepared_fixture() -> (Fixture, String) {
    let fixture = modify_add_delete_fixture();
    let plan = plan(&fixture.store, RewindScope::Code);
    assert!(plan.can_files);
    (fixture, plan.plan_id)
}

#[test]
fn commit_rewind_modify_add_delete_persists_progress_and_cleans_staging() {
    let (fixture, plan_id) = prepared_fixture();
    let result = commit(&fixture, &plan_id, b"conversation-forward").unwrap();

    assert!(result.ok);
    assert!(result.undo_available);
    assert_eq!(read(fixture.root.path(), "a.txt"), b"a-before");
    assert_eq!(read(fixture.root.path(), "c.txt"), b"c-before");
    assert!(!fixture.root.path().join("b.txt").exists());
    assert_eq!(result.files.len(), 3);
    assert!(result.error.is_empty());

    let durable = single_manifest(&fixture.dir).0;
    assert_eq!(durable.id, result.transaction_id);
    assert_eq!(durable.state, TransactionState::Committed);
    assert!(durable.targets.iter().all(|target| target.published));
    assert!(durable.error.is_empty());
    assert!(!durable.targets.iter().any(|target| {
        !target.publish_tmp.is_empty() && Path::new(&target.publish_tmp).exists()
    }));
    assert!(
        !durable
            .targets
            .iter()
            .filter_map(|target| (!target.backup_path.is_empty()).then_some(&target.backup_path))
            .any(|path| Path::new(path).exists())
    );
    let error = commit(&fixture, &plan_id, b"conversation-forward").unwrap_err();
    assert!(matches!(
        error,
        TransactionError::Rewind(RewindError::UnknownOrExpiredPlan)
    ));
}

#[test]
fn crash_after_prepared_leaves_targets_unchanged_and_temp_durable() {
    let (fixture, plan_id) = prepared_fixture();
    let injection = TransactionInjection::crash(TransactionPhase::CrashAfterPrepared);
    let error = fixture
        .store
        .commit_rewind(&plan_id, 7, b"conversation-forward", None, Some(&injection))
        .unwrap_err();
    assert!(matches!(
        error,
        TransactionError::InjectedCrash {
            phase: TransactionPhase::CrashAfterPrepared
        }
    ));

    assert_eq!(read(fixture.root.path(), "a.txt"), b"a-after");
    assert_eq!(read(fixture.root.path(), "b.txt"), b"b-created");
    let durable = single_manifest(&fixture.dir).0;
    assert_eq!(durable.state, TransactionState::Prepared);
    assert!(durable.targets.iter().all(|target| !target.published));
    assert!(
        durable
            .targets
            .iter()
            .filter(|target| !target.publish_tmp.is_empty())
            .all(|target| Path::new(&target.publish_tmp).exists())
    );
    assert!(
        durable
            .targets
            .iter()
            .filter(|target| !target.publish_tmp.is_empty())
            .any(|target| fs::metadata(&target.publish_tmp).unwrap().len() > 0)
    );
    assert!(
        !durable
            .targets
            .iter()
            .filter_map(|target| (!target.backup_path.is_empty()).then_some(&target.backup_path))
            .any(|path| Path::new(path).exists())
    );
}

#[test]
fn prepared_manifest_failure_cleans_publish_temps() {
    let (fixture, plan_id) = prepared_fixture();
    fs::write(super::types::transaction_dir(&fixture.dir), b"blocked").unwrap();

    let error = commit(&fixture, &plan_id, b"forward").unwrap_err();

    let leftovers: Vec<_> = fs::read_dir(fixture.root.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_string_lossy().contains(".reasonix-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "stale transaction temps: {leftovers:?}"
    );
    assert!(error.phases().contains(&TransactionPhase::PersistPrepared));
    assert_eq!(read(fixture.root.path(), "a.txt"), b"a-after");
    assert_eq!(read(fixture.root.path(), "b.txt"), b"b-created");
    assert!(!fixture.root.path().join("c.txt").exists());
}

#[test]
fn prepare_failure_cleans_temps_without_persisting_aborted_manifest() {
    let (fixture, plan_id) = prepared_fixture();
    let injection = TransactionInjection::fail(TransactionPhase::PersistPrepared);

    let error = fixture
        .store
        .commit_rewind(&plan_id, 7, b"forward", None, Some(&injection))
        .unwrap_err();

    assert!(error.phases().contains(&TransactionPhase::PersistPrepared));
    assert_no_manifest(&fixture.dir);
    assert!(fixture.store.current_undo_offer().is_none());
    assert_eq!(read(fixture.root.path(), "a.txt"), b"a-after");
    assert_eq!(read(fixture.root.path(), "b.txt"), b"b-created");
    assert!(!fixture.root.path().join("c.txt").exists());
    let leftovers: Vec<_> = fs::read_dir(fixture.root.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_string_lossy().contains(".reasonix-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "stale transaction temps: {leftovers:?}"
    );
}

#[test]
fn missing_restore_blob_rejects_before_target_mutation() {
    let (mut fixture, _) = prepared_fixture();
    let configured = Store::new_with_config(
        Some(&fixture.dir),
        fixture.root.path(),
        StoreConfig {
            retain: 1,
            ..Default::default()
        },
    );
    fixture.store = Arc::new(configured);
    let plan = plan(&fixture.store, RewindScope::Code);
    let plan_id = plan.plan_id;
    fixture.store.begin(8, "", 0).unwrap();
    write(fixture.root.path(), "a.txt", "a-before");
    fixture
        .store
        .capture_before("a.txt", CaptureBeforeOpts::default());
    write(fixture.root.path(), "a.txt", "a-after");
    fixture
        .store
        .capture_after("a.txt", CaptureAfterOpts::default())
        .unwrap();
    fixture.store.begin(9, "", 0).unwrap();
    assert!(
        read_json_file::<Checkpoint>(&turn_path(&fixture.dir, 0, true))
            .unwrap()
            .expired_file_payload
    );
    fixture
        .store
        .blobs()
        .unwrap()
        .remove(&digest(b"a-before"))
        .unwrap();
    assert!(!fixture.store.blobs().unwrap().has(&digest(b"a-before")));

    let error = commit(&fixture, &plan_id, b"forward").unwrap_err();
    match error {
        TransactionError::PrecheckConflicts(conflicts) => {
            let conflict = conflicts
                .iter()
                .find(|conflict| conflict.path == "a.txt")
                .expect("missing restore payload conflict");
            assert_eq!(conflict.reason, CONFLICT_MISSING_PAYLOAD);
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert_eq!(read(fixture.root.path(), "a.txt"), b"a-after");
    assert_eq!(read(fixture.root.path(), "b.txt"), b"b-created");
    assert!(!fixture.root.path().join("c.txt").exists());
    assert_no_manifest(&fixture.dir);
    assert!(matches!(
        commit(&fixture, &plan_id, b"forward").unwrap_err(),
        TransactionError::Rewind(RewindError::UnknownOrExpiredPlan)
    ));
}

#[test]
fn publish_failure_compensates_published_files_and_aborts() {
    let (fixture, plan_id) = prepared_fixture();
    let injection = TransactionInjection::fail_after(TransactionPhase::PublishFile, 1);
    let error = fixture
        .store
        .commit_rewind(&plan_id, 7, b"conversation-forward", None, Some(&injection))
        .unwrap_err();
    assert!(matches!(
        error,
        TransactionError::Operation {
            phase: TransactionPhase::PublishFile,
            ..
        }
    ));

    assert_eq!(read(fixture.root.path(), "a.txt"), b"a-after");
    assert_eq!(read(fixture.root.path(), "b.txt"), b"b-created");
    let durable = single_manifest(&fixture.dir).0;
    assert_eq!(durable.state, TransactionState::Aborted);
    assert!(durable.targets[0].published);
    assert!(!durable.error.is_empty());
    assert!(!durable.targets.iter().any(|target| {
        !target.publish_tmp.is_empty() && Path::new(&target.publish_tmp).exists()
    }));
    assert!(
        !durable
            .targets
            .iter()
            .filter_map(|target| (!target.backup_path.is_empty()).then_some(&target.backup_path))
            .any(|path| Path::new(path).exists())
    );
}

#[test]
fn compensation_retains_forward_and_backup_read_errors() {
    let fixture = fixture();
    write(fixture.root.path(), "a.txt", "after");
    let forward_blob = fixture.store.blobs().unwrap().put(b"forward").unwrap();
    fixture
        .store
        .blobs()
        .unwrap()
        .remove(&forward_blob)
        .unwrap();
    let target = TransactionTarget {
        path: "a.txt".to_owned(),
        abs_path: fixture
            .root
            .path()
            .join("a.txt")
            .to_string_lossy()
            .into_owned(),
        restore_existed: true,
        restore_mode: live_mode(),
        restore_sha: digest(b"before"),
        forward_existed: true,
        forward_mode: live_mode(),
        forward_sha: digest(b"forward"),
        forward_blob,
        backup_path: fixture
            .root
            .path()
            .join("missing.bak")
            .to_string_lossy()
            .into_owned(),
        published: true,
        action: "write".to_owned(),
        ..TransactionTarget::default()
    };

    let error = transaction_compensate::compensate(
        &fixture.store,
        std::slice::from_ref(&target),
        &mut Vec::new(),
        None,
    )
    .unwrap_err();
    let TransactionError::Compensation(errors) = error else {
        panic!("expected compensation read errors");
    };
    assert_eq!(errors.len(), 1);
    let TransactionError::Compensation(errors) = &errors[0] else {
        panic!("expected both compensation read errors");
    };
    assert_eq!(errors.len(), 2);
    assert!(matches!(
        &errors[0],
        TransactionError::Operation {
            phase: TransactionPhase::CompensateFile,
            source,
            ..
        } if matches!(source.as_ref(), TransactionError::Blob(BlobError::Io { .. }))
    ));
    assert!(matches!(
        &errors[1],
        TransactionError::Operation {
            phase: TransactionPhase::CompensateFile,
            source,
            ..
        } if matches!(source.as_ref(), TransactionError::Secure(SecureError::Io { .. }))
    ));
}

#[test]
fn published_intent_persistence_failure_does_not_mark_target_published() {
    let (fixture, plan_id) = prepared_fixture();
    let injection = TransactionInjection::fail(TransactionPhase::PersistPublishedIntent);
    let error = fixture
        .store
        .commit_rewind(&plan_id, 7, b"conversation-forward", None, Some(&injection))
        .unwrap_err();
    assert!(matches!(
        error,
        TransactionError::Operation {
            phase: TransactionPhase::PersistPublishedIntent,
            ..
        }
    ));
    assert_eq!(read(fixture.root.path(), "a.txt"), b"a-after");
    assert_eq!(read(fixture.root.path(), "b.txt"), b"b-created");
    let durable = single_manifest(&fixture.dir).0;
    assert_eq!(durable.state, TransactionState::Aborted);
    assert!(durable.targets.iter().all(|target| !target.published));
    assert!(!durable.targets.iter().any(|target| {
        !target.publish_tmp.is_empty() && Path::new(&target.publish_tmp).exists()
    }));
}

#[test]
fn session_revision_is_revalidated_and_plan_is_consumed() {
    let (fixture, plan_id) = prepared_fixture();
    let error = fixture
        .store
        .commit_rewind(&plan_id, 8, b"conversation-forward", None, None)
        .unwrap_err();
    assert!(matches!(
        error,
        TransactionError::Rewind(RewindError::SessionRevisionMismatch)
    ));
    assert_eq!(read(fixture.root.path(), "a.txt"), b"a-after");
    let error = commit(&fixture, &plan_id, b"conversation-forward").unwrap_err();
    assert!(matches!(
        error,
        TransactionError::Rewind(RewindError::UnknownOrExpiredPlan)
    ));

    let plan = plan(&fixture.store, RewindScope::Code);
    let result = commit(&fixture, &plan.plan_id, b"conversation-forward").unwrap();
    assert!(result.ok);
    let error = commit(&fixture, &plan.plan_id, b"conversation-forward").unwrap_err();
    assert!(matches!(
        error,
        TransactionError::Rewind(RewindError::UnknownOrExpiredPlan)
    ));
}

#[test]
fn workspace_token_is_revalidated_after_barrier_generation_changes() {
    let (fixture, plan_id) = prepared_fixture();
    let writer = fixture.store.barrier().try_enter_write().unwrap();
    drop(writer);
    let error = commit(&fixture, &plan_id, b"conversation-forward").unwrap_err();
    assert!(matches!(
        error,
        TransactionError::WorkspaceTokenMismatch { .. }
    ));
    assert_eq!(read(fixture.root.path(), "a.txt"), b"a-after");
}

#[test]
fn active_writer_is_revalidated_before_prepare() {
    let (fixture, plan_id) = prepared_fixture();
    fixture.store.set_active_writers(vec![active_writer()]);
    let error = commit(&fixture, &plan_id, b"conversation-forward").unwrap_err();
    assert!(matches!(error, TransactionError::ActiveWriters));
    assert_eq!(read(fixture.root.path(), "a.txt"), b"a-after");
    assert_no_manifest(&fixture.dir);
    assert!(matches!(
        commit(&fixture, &plan_id, b"conversation-forward").unwrap_err(),
        TransactionError::Rewind(RewindError::UnknownOrExpiredPlan)
    ));

    fixture.store.set_active_writers(Vec::new());
    let plan = plan(&fixture.store, RewindScope::Code);
    assert!(
        commit(&fixture, &plan.plan_id, b"conversation-forward")
            .unwrap()
            .ok
    );
}

#[test]
fn precheck_is_rerun_after_prepare() {
    let (fixture, plan_id) = prepared_fixture();
    write(fixture.root.path(), "a.txt", "external-edit");
    let error = commit(&fixture, &plan_id, b"conversation-forward").unwrap_err();
    assert!(matches!(error, TransactionError::PrecheckConflicts { .. }));
    assert_eq!(read(fixture.root.path(), "a.txt"), b"external-edit");
    assert_no_manifest(&fixture.dir);
}

#[test]
fn busy_barrier_rejection_releases_no_permit() {
    let (fixture, plan_id) = prepared_fixture();
    let exclusive = fixture.store.barrier().try_enter_exclusive().unwrap();
    let started = Instant::now();
    let error = commit(&fixture, &plan_id, b"conversation-forward").unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(matches!(error, TransactionError::BarrierBusy));
    assert_no_manifest(&fixture.dir);
    assert!(matches!(
        commit(&fixture, &plan_id, b"conversation-forward").unwrap_err(),
        TransactionError::Rewind(RewindError::UnknownOrExpiredPlan)
    ));
    drop(exclusive);
    let plan = plan(&fixture.store, RewindScope::Code);
    assert!(
        commit(&fixture, &plan.plan_id, b"conversation-forward")
            .unwrap()
            .ok
    );
}

#[test]
fn commit_rewind_rejects_unknown_and_consumed_plans() {
    let (fixture, plan_id) = prepared_fixture();
    let error = commit(&fixture, "unknown", b"forward").unwrap_err();
    assert!(matches!(
        error,
        TransactionError::Rewind(RewindError::UnknownOrExpiredPlan)
    ));
    assert!(commit(&fixture, &plan_id, b"forward").unwrap().ok);
    let error = commit(&fixture, &plan_id, b"forward").unwrap_err();
    assert!(matches!(
        error,
        TransactionError::Rewind(RewindError::UnknownOrExpiredPlan)
    ));
}

#[test]
fn commit_rewind_rejects_expired_plan() {
    let (fixture, plan_id) = prepared_fixture();
    let current = plan(&fixture.store, RewindScope::Code);
    let now = CreatedAt::from_datetime(current.created_at.get() + chrono::Duration::minutes(11));
    let error = fixture
        .store
        .commit_rewind_at(&plan_id, 7, b"forward", None, None, now)
        .unwrap_err();
    assert!(matches!(
        error,
        TransactionError::Rewind(RewindError::UnknownOrExpiredPlan)
    ));
}

#[test]
fn inline_preimage_without_encoding_restores_current_gbk_bytes() {
    let mut fixture = fixture();
    let before = reasonix_core::fileencoding::encode("before €", Kind::Gb18030).unwrap();
    write_bytes(fixture.root.path(), "encoding.txt", &before);
    let checkpoints = [checkpoint(
        0,
        vec![FileSnap {
            content: Some("before €".into()),
            sha256: digest(&before),
            ..owned_file(
                "encoding.txt",
                None,
                Some(true),
                &digest(&before),
                live_mode(),
            )
        }],
    )];
    fixture.store = Arc::new(load(fixture.root.path(), &fixture.dir, &checkpoints));
    let plan = plan(&fixture.store, RewindScope::Code);
    assert!(plan.can_files);

    assert!(commit(&fixture, &plan.plan_id, b"forward").unwrap().ok);
    assert_eq!(read(fixture.root.path(), "encoding.txt"), before);
}

#[test]
fn inline_preimage_without_encoding_restores_current_utf16_bom_bytes() {
    let mut fixture = fixture();
    let before = reasonix_core::fileencoding::encode("before €", Kind::Utf16Le).unwrap();
    write_bytes(fixture.root.path(), "encoding.txt", &before);
    let checkpoints = [checkpoint(
        0,
        vec![FileSnap {
            content: Some("before €".into()),
            sha256: digest(&before),
            ..owned_file(
                "encoding.txt",
                None,
                Some(true),
                &digest(&before),
                live_mode(),
            )
        }],
    )];
    fixture.store = Arc::new(load(fixture.root.path(), &fixture.dir, &checkpoints));
    let plan = plan(&fixture.store, RewindScope::Code);
    assert!(plan.can_files);

    assert!(commit(&fixture, &plan.plan_id, b"forward").unwrap().ok);
    assert_eq!(read(fixture.root.path(), "encoding.txt"), before);
}

#[test]
fn blob_restore_uses_raw_content_addressed_payload() {
    let mut fixture = fixture();
    let restore = b"\xff\xferaw\x00payload";
    let blob = fixture.store.blobs().unwrap().put(restore).unwrap();
    write(fixture.root.path(), "a.txt", "after");
    let checkpoints = [checkpoint(
        0,
        vec![FileSnap {
            blob_ref: blob.clone(),
            sha256: blob,
            ..owned_file("a.txt", None, Some(true), &digest(b"after"), live_mode())
        }],
    )];
    fixture.store = Arc::new(load(fixture.root.path(), &fixture.dir, &checkpoints));
    let plan = plan(&fixture.store, RewindScope::Code);
    assert!(plan.can_files);
    assert!(commit(&fixture, &plan.plan_id, b"forward").unwrap().ok);
    assert_eq!(read(fixture.root.path(), "a.txt"), restore);
}

#[test]
fn restore_payload_loader_accepts_legacy_sha_addressed_blob() {
    let mut fixture = fixture();
    let restore = b"legacy-sha-payload";
    let blob = fixture.store.blobs().unwrap().put(restore).unwrap();
    write(fixture.root.path(), "a.txt", "after");
    let checkpoints = [checkpoint(
        0,
        vec![FileSnap {
            sha256: blob.clone(),
            ..owned_file("a.txt", None, Some(true), &digest(b"after"), live_mode())
        }],
    )];
    fixture.store = Arc::new(load(fixture.root.path(), &fixture.dir, &checkpoints));
    let plan = plan(&fixture.store, RewindScope::Code);
    assert!(plan.can_files, "{plan:?}");

    assert!(commit(&fixture, &plan.plan_id, b"forward").unwrap().ok);
    assert_eq!(read(fixture.root.path(), "a.txt"), restore);
}

#[test]
fn transaction_inline_wire_preserves_present_empty_payload() {
    let missing: TransactionTarget = serde_json::from_value(serde_json::json!({})).unwrap();
    assert!(
        serde_json::to_value(&missing)
            .unwrap()
            .get("forwardInline")
            .is_none()
    );
    let empty: TransactionTarget = serde_json::from_value(serde_json::json!({
        "forwardInline": ""
    }))
    .unwrap();
    let value = serde_json::to_value(&empty).unwrap();
    assert_eq!(value["forwardInline"], "");
}

#[test]
fn compensation_recovers_crash_between_backup_and_publish_renames() {
    let fixture = fixture();
    write(fixture.root.path(), "a.txt", "forward");
    let absolute = fixture.root.path().join("a.txt");
    let (publish, backup) =
        transaction_prepare::sibling_paths(&absolute, "tx-crash-gap", 0).unwrap();
    fs::write(&publish, b"restore").unwrap();
    fs::rename(&absolute, &backup).unwrap();
    let target = TransactionTarget {
        path: "a.txt".to_owned(),
        abs_path: absolute.to_string_lossy().into_owned(),
        restore_existed: true,
        restore_mode: live_mode(),
        restore_sha: digest(b"restore"),
        forward_existed: true,
        forward_mode: live_mode(),
        forward_sha: digest(b"forward"),
        forward_inline: Some(b"forward".to_vec()),
        publish_tmp: publish.to_string_lossy().into_owned(),
        backup_path: backup.to_string_lossy().into_owned(),
        published: true,
        action: "write".to_owned(),
        ..TransactionTarget::default()
    };

    transaction_compensate::compensate(
        &fixture.store,
        std::slice::from_ref(&target),
        &mut Vec::new(),
        None,
    )
    .unwrap();

    assert_eq!(read(fixture.root.path(), "a.txt"), b"forward");
    assert!(!publish.exists());
    assert!(!backup.exists());
}

#[test]
fn publish_target_rejects_preexisting_backup() {
    let (fixture, plan_id) = prepared_fixture();
    let injection = TransactionInjection::crash(TransactionPhase::CrashAfterPrepared);
    assert!(
        fixture
            .store
            .commit_rewind(&plan_id, 7, b"forward", None, Some(&injection))
            .is_err()
    );
    let durable = single_manifest(&fixture.dir).0;
    let target = durable.targets[0].clone();
    write_bytes(
        fixture.root.path(),
        &target.backup_path,
        b"unrelated-backup",
    );
    let error = transaction::publish_target(&fixture.store, &target).unwrap_err();
    assert!(matches!(
        error,
        TransactionError::BackupAlreadyExists { .. }
    ));
    assert_eq!(read(fixture.root.path(), "a.txt"), b"a-after");
    assert_eq!(
        read(fixture.root.path(), &target.backup_path),
        b"unrelated-backup"
    );
}

#[test]
fn ownership_sync_updates_latest_after_identity_before_commit() {
    let (fixture, plan_id) = prepared_fixture();
    assert!(commit(&fixture, &plan_id, b"forward").unwrap().ok);
    let latest = read_json_file::<Checkpoint>(&turn_path(&fixture.dir, 0, false)).unwrap();
    let a = latest
        .files
        .iter()
        .find(|file| file.path == "a.txt")
        .unwrap();
    assert_eq!(a.after_sha256, digest(b"a-before"));
    assert_eq!(a.after_mode, live_mode());
    let b = latest
        .files
        .iter()
        .find(|file| file.path == "b.txt")
        .unwrap();
    assert_eq!(b.after_existed, Some(false));
    let c = latest
        .files
        .iter()
        .find(|file| file.path == "c.txt")
        .unwrap();
    assert_eq!(c.after_existed, Some(true));
    assert_eq!(c.after_sha256, digest(b"c-before"));
}
