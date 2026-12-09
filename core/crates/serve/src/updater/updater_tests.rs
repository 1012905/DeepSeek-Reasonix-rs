//! Security-branch tests for the updater: verification, digest, downgrade
//! guard, host boundary, staging cleanup, and backup rollback.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::collections::HashMap;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::updater::manifest::{current_platform_key, parse};
use crate::updater::store::{FsStore, InstallSystem, StoreError};
use crate::updater::transport::{digest_hex, host_allowed, validate_url};
use crate::updater::verify::verify_with;
use crate::updater::{InstallStartError, Phase, Updater, UpdaterConfig, downgrade_refused};

// ---------------------------------------------------------------------------
// minisign fixtures: a throwaway keypair the embedded release key never sees.
// ---------------------------------------------------------------------------

fn keypair() -> (String, [u8; 32], Ed25519KeyPair) {
    let seed = [7u8; 32];
    let kp = Ed25519KeyPair::from_seed_unchecked(&seed).expect("test keypair");
    let pub_key: [u8; 32] = kp.public_key().as_ref().try_into().expect("pub key");
    let mut body = Vec::new();
    body.extend_from_slice(&0x6445u16.to_le_bytes());
    body.extend_from_slice(&u64::from_le_bytes(pub_key[..8].try_into().unwrap()).to_le_bytes());
    body.extend_from_slice(&pub_key);
    let pub_text = format!(
        "untrusted comment: test public key\n{}\n",
        BASE64.encode(body)
    );
    (pub_text, pub_key, kp)
}

fn sign(pub_key: &[u8; 32], kp: &Ed25519KeyPair, msg: &[u8]) -> Vec<u8> {
    let mut sig_body = Vec::new();
    sig_body.extend_from_slice(&0x6445u16.to_le_bytes());
    sig_body.extend_from_slice(&u64::from_le_bytes(pub_key[..8].try_into().unwrap()).to_le_bytes());
    let sig = kp.sign(msg);
    sig_body.extend_from_slice(sig.as_ref());
    let trusted = "trusted comment: timestamp:1700000000";
    let mut global = Vec::new();
    global.extend_from_slice(&sig_body[10..]);
    global.extend_from_slice(trusted.as_bytes());
    let comment_sig = kp.sign(&global);
    let mut out = String::from("untrusted comment: test signature\n");
    out.push_str(&BASE64.encode(&sig_body));
    out.push('\n');
    out.push_str(trusted);
    out.push('\n');
    out.push_str(&BASE64.encode(comment_sig.as_ref()));
    out.into_bytes()
}

/// A catalog whose platform entry matches the host running the test, so the
/// install path resolves on Windows, Linux, and macOS alike.
fn host_platform_manifest(base: &str, asset: &str, sha256: String, size: u64) -> serde_json::Value {
    let mut platforms = serde_json::Map::new();
    let entry = serde_json::json!({
        "url": format!("{base}/{asset}"),
        "sha256": sha256,
        "signature": format!("{base}/{asset}.minisig"),
        "size": size,
    });
    platforms.insert(current_platform_key().to_owned(), entry);
    serde_json::json!({
        "version": "0.10.1",
        "notes": "",
        "pub_date": "2026-12-06T00:00:00Z",
        "platforms": serde_json::Value::Object(platforms),
    })
}

#[test]
fn a_valid_signature_roundtrips() {
    let (pub_text, pub_key, kp) = keypair();
    let msg = b"reasonix studio artifact bytes";
    let sig = sign(&pub_key, &kp, msg);
    verify_with(&pub_text, msg, &sig).expect("valid fixture must verify");
}

#[test]
fn a_tampered_artifact_is_rejected_by_signature() {
    let (pub_text, pub_key, kp) = keypair();
    let sig = sign(&pub_key, &kp, b"original bytes");
    let tampered = b"tampered bytes";
    assert!(verify_with(&pub_text, tampered, &sig).is_err());
}

#[test]
fn a_tampered_signature_is_rejected() {
    let (pub_text, pub_key, kp) = keypair();
    let msg = b"artifact bytes";
    let mut sig = sign(&pub_key, &kp, msg);
    // Flip one byte inside the base64 signature line.
    let at = sig.len() - 3;
    sig[at] ^= 1;
    assert!(verify_with(&pub_text, msg, &sig).is_err());
}

#[test]
fn a_foreign_public_key_cannot_verify() {
    let (pub_text, _, _) = keypair();
    let other = Ed25519KeyPair::from_seed_unchecked(&[9u8; 32]).expect("second keypair");
    let other_pub: [u8; 32] = other.public_key().as_ref().try_into().expect("pub key");
    let sig = sign(&other_pub, &other, b"msg");
    assert!(verify_with(&pub_text, b"msg", &sig).is_err());
}

#[test]
fn catalog_missing_a_platform_field_is_rejected() {
    let bad = r#"{"version":"0.10.0","notes":"","pub_date":"2026-12-06T00:00:00Z","platforms":{"windows-x86_64":{"url":"https://github.com/1012905/DeepSeek-Reasonix-rs/releases/download/studio-v0.10.0/a.exe","sha256":"abc","size":1}}}"#;
    let err = parse(bad.as_bytes()).expect_err("missing signature must fail");
    assert!(err.to_string().contains("signature"), "{err}");
}

#[test]
fn sha256_digest_matches_the_known_empty_vector() {
    assert_eq!(
        digest_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn downgrade_is_refused_unless_rollback_is_requested() {
    assert!(downgrade_refused("0.9.0", "0.10.0", false));
    assert!(!downgrade_refused("0.9.0", "0.10.0", true));
    assert!(!downgrade_refused("0.10.0", "0.9.0", false));
    assert!(!downgrade_refused("0.9.0", "0.9.0", false));
}

#[test]
fn host_allow_list_blocks_foreign_and_spoofed_hosts() {
    assert!(host_allowed("github.com"));
    assert!(host_allowed("objects.githubusercontent.com"));
    assert!(host_allowed("release-assets.githubusercontent.com"));
    assert!(!host_allowed("evil.com"));
    assert!(!host_allowed("github.com.evil.com"));
    assert!(!host_allowed("notgithub.com"));
}

#[test]
fn plain_http_is_refused_unless_the_loopback_drill_allows_it() {
    assert!(validate_url("http://127.0.0.1:8080/latest.json", true).is_ok());
    assert!(validate_url("http://127.0.0.1:8080/latest.json", false).is_err());
    assert!(validate_url("https://evil.example/x", false).is_err());
}

#[test]
fn a_cancel_leaves_no_half_package_in_staging() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = FsStore::new(dir.path().to_path_buf(), "0.9.0".to_owned()).expect("store");
    std::fs::write(dir.path().join("staging").join("junk.bin"), b"half-package")
        .expect("stage junk");
    store.clean_staging().expect("clean staging");
    let entries: Vec<_> = std::fs::read_dir(dir.path().join("staging"))
        .expect("read staging")
        .collect();
    assert!(entries.is_empty(), "staging must be empty after cancel");
}

#[test]
fn a_failed_apply_keeps_the_backup_and_rollback_restores_it() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = FsStore::new(dir.path().to_path_buf(), "0.9.0".to_owned()).expect("store");
    std::fs::write(dir.path().join("current").join("app.bin"), b"old-bytes").expect("old app");

    let staged = dir.path().join("staging").join("0.10.0.artifact");
    std::fs::write(&staged, b"new-bytes").expect("stage new");
    store.swap_in(&staged, "0.10.0").expect("swap in");

    // The previous copy survives as the rollback backup.
    assert!(dir.path().join("backup").join("app.bin").exists());
    assert_eq!(
        std::fs::read(dir.path().join("current").join("0.10.0.artifact")).unwrap(),
        b"new-bytes"
    );

    // Rollback restores the previous copy.
    store.rollback().expect("rollback");
    assert_eq!(
        std::fs::read(dir.path().join("current").join("app.bin")).unwrap(),
        b"old-bytes"
    );
}

#[test]
fn swapping_a_missing_staged_artifact_refuses_without_touching_current() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = FsStore::new(dir.path().to_path_buf(), "0.9.0".to_owned()).expect("store");
    std::fs::write(dir.path().join("current").join("app.bin"), b"old-bytes").expect("old app");
    let missing = dir.path().join("staging").join("missing.artifact");
    let err = store
        .swap_in(&missing, "0.10.0")
        .expect_err("missing staged must fail");
    assert!(matches!(err, StoreError::InstallerFailed(_)));
    assert_eq!(
        std::fs::read(dir.path().join("current").join("app.bin")).unwrap(),
        b"old-bytes"
    );
}

// ---------------------------------------------------------------------------
// Local mirror drill: download -> verify -> swap -> health -> restart commit,
// against a loopback static mirror signed with the throwaway fixture key. The
// private half lives only in this test; nothing is committed.
// ---------------------------------------------------------------------------

async fn static_mirror(
    files: std::sync::Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>>,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let files = files.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    head.extend_from_slice(&buf[..n]);
                    if head.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head_str = String::from_utf8_lossy(&head);
                let path = head_str
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_owned();
                let body = files
                    .lock()
                    .expect("mirror lock")
                    .get(&path)
                    .cloned()
                    .unwrap_or_default();
                let status = if body.is_empty() {
                    "404 Not Found"
                } else {
                    "200 OK"
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.write_all(&body).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn local_mirror_drill_downloads_verifies_swaps_and_reports_health() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (pub_text, pub_key, kp) = keypair();
    let asset = b"Reasonix Studio (Rust) 0.10.1 portable bundle bytes";
    let sha = digest_hex(asset);
    let signature = sign(&pub_key, &kp, asset);
    let size = asset.len() as u64;

    let files: std::sync::Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>> =
        std::sync::Arc::new(std::sync::Mutex::new(HashMap::new()));
    files
        .lock()
        .expect("mirror lock")
        .insert("/app.bin".to_owned(), asset.to_vec());
    files
        .lock()
        .expect("mirror lock")
        .insert("/app.bin.minisig".to_owned(), signature);
    let base = static_mirror(files.clone()).await;

    let latest = host_platform_manifest(&base, "app.bin", sha, size);
    files.lock().expect("mirror lock").insert(
        "/latest.json".to_owned(),
        serde_json::to_vec(&latest).unwrap(),
    );

    let mut config = UpdaterConfig::production("0.10.0".to_owned());
    config.catalog_url = format!("{base}/latest.json");
    config.allow_http_loopback = true;
    config.public_key = Some(pub_text);
    let store = FsStore::new(dir.path().to_path_buf(), "0.10.0".to_owned()).expect("store");
    let updater = Updater::new(config, store).expect("updater");

    let hub = updater.versions_hub().await;
    assert_eq!(hub.latest, "0.10.1");
    assert!(hub.newer);

    updater
        .start_install("0.10.1", false)
        .expect("start install");
    for _ in 0..250 {
        let progress = updater.progress();
        if matches!(
            progress.phase,
            Phase::Ready | Phase::Error | Phase::Cancelled
        ) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let progress = updater.progress();
    assert_eq!(
        progress.phase,
        Phase::Ready,
        "code={:?} err={:?}",
        progress.code,
        progress.err
    );

    let health = updater.health();
    assert_eq!(health.current, "0.10.0");
    let last = health.last.expect("recorded outcome");
    assert_eq!(last.outcome, "success");
    assert_eq!(last.version, "0.10.1");

    // The verified bundle occupies the active slot; the staging slot is clean.
    let active = dir.path().join("current").join("0.10.1.artifact");
    assert_eq!(std::fs::read(active).expect("active bundle"), asset);
    assert!(
        dir.path()
            .join("staging")
            .read_dir()
            .unwrap()
            .next()
            .is_none()
    );

    // The restart commits against the verified copy; this kernel has no shell
    // boundary to relaunch through, so that step answers ready rather than
    // spawning a successor.
    updater
        .commit_restart("0.10.1", false)
        .expect("restart commit");
}

#[tokio::test]
async fn a_sha256_mismatch_keeps_the_old_copy_and_cleans_staging() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (pub_text, pub_key, kp) = keypair();
    let asset = b"0.10.1 bundle bytes that fail the catalog digest";
    let signature = sign(&pub_key, &kp, asset);
    let size = asset.len() as u64;

    let files: std::sync::Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>> =
        std::sync::Arc::new(std::sync::Mutex::new(HashMap::new()));
    files
        .lock()
        .expect("mirror lock")
        .insert("/app.bin".to_owned(), asset.to_vec());
    files
        .lock()
        .expect("mirror lock")
        .insert("/app.bin.minisig".to_owned(), signature);
    let base = static_mirror(files.clone()).await;

    // The catalog claims a digest that does not match the downloaded bytes.
    let wrong_sha = "0".repeat(64);
    let latest = host_platform_manifest(&base, "app.bin", wrong_sha, size);
    files.lock().expect("mirror lock").insert(
        "/latest.json".to_owned(),
        serde_json::to_vec(&latest).unwrap(),
    );

    let mut config = UpdaterConfig::production("0.10.0".to_owned());
    config.catalog_url = format!("{base}/latest.json");
    config.allow_http_loopback = true;
    config.public_key = Some(pub_text);
    let store = FsStore::new(dir.path().to_path_buf(), "0.10.0".to_owned()).expect("store");
    let updater = Updater::new(config, store).expect("updater");

    updater
        .start_install("0.10.1", false)
        .expect("start install");
    for _ in 0..250 {
        let progress = updater.progress();
        if matches!(progress.phase, Phase::Error | Phase::Cancelled) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let progress = updater.progress();
    assert_eq!(progress.phase, Phase::Error);
    assert_eq!(progress.code.as_deref(), Some("update.signature_invalid"));
    // The old slot is untouched and staging holds no half package.
    assert!(
        dir.path()
            .join("current")
            .read_dir()
            .unwrap()
            .next()
            .is_none()
    );
    assert!(
        dir.path()
            .join("staging")
            .read_dir()
            .unwrap()
            .next()
            .is_none()
    );
}

#[tokio::test]
async fn an_unreachable_catalog_records_a_failure_without_touching_the_copy() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut config = UpdaterConfig::production("0.10.0".to_owned());
    config.catalog_url = "http://127.0.0.1:1/latest.json".to_owned();
    config.allow_http_loopback = true;
    let store = FsStore::new(dir.path().to_path_buf(), "0.10.0".to_owned()).expect("store");
    let updater = Updater::new(config, store).expect("updater");

    updater
        .start_install("0.10.1", false)
        .expect("start install");
    for _ in 0..250 {
        let progress = updater.progress();
        if matches!(progress.phase, Phase::Error) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let progress = updater.progress();
    assert_eq!(progress.phase, Phase::Error);
    assert_eq!(progress.code.as_deref(), Some("update.catalog_unreachable"));
    assert!(
        dir.path()
            .join("current")
            .read_dir()
            .unwrap()
            .next()
            .is_none()
    );

    // The hub still answers the running version with a structured reason,
    // rather than degrading to a "no install" state when offline.
    let hub = updater.versions_hub().await;
    assert_eq!(hub.current, "0.10.0");
    assert!(hub.err.is_some());
    assert!(!hub.newer);
    assert!(hub.latest.is_empty());
}

#[tokio::test]
async fn a_catalog_without_this_platform_records_no_package_and_keeps_the_copy() {
    let dir = tempfile::tempdir().expect("temp dir");
    let files: std::sync::Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>> =
        std::sync::Arc::new(std::sync::Mutex::new(HashMap::new()));
    let base = static_mirror(files.clone()).await;

    // The manifest deliberately lists a platform this host cannot install, so
    // the lookup resolves to `no_package` on every target.
    let latest = serde_json::json!({
        "version": "0.10.1",
        "notes": "",
        "pub_date": "2026-12-06T00:00:00Z",
        "platforms": {
            "never-this-platform": {
                "url": format!("{base}/app.bin"),
                "sha256": "a".repeat(64),
                "signature": format!("{base}/app.bin.minisig"),
                "size": 1,
            }
        }
    });
    files.lock().expect("mirror lock").insert(
        "/latest.json".to_owned(),
        serde_json::to_vec(&latest).unwrap(),
    );

    let mut config = UpdaterConfig::production("0.10.0".to_owned());
    config.catalog_url = format!("{base}/latest.json");
    config.allow_http_loopback = true;
    let store = FsStore::new(dir.path().to_path_buf(), "0.10.0".to_owned()).expect("store");
    let updater = Updater::new(config, store).expect("updater");

    updater
        .start_install("0.10.1", false)
        .expect("start install");
    for _ in 0..250 {
        let progress = updater.progress();
        if matches!(progress.phase, Phase::Error) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let progress = updater.progress();
    assert_eq!(progress.phase, Phase::Error);
    assert_eq!(progress.code.as_deref(), Some("update.no_package"));
    assert!(
        dir.path()
            .join("current")
            .read_dir()
            .unwrap()
            .next()
            .is_none()
    );
}

#[tokio::test]
async fn a_second_concurrent_install_is_refused_while_the_first_is_starting() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut config = UpdaterConfig::production("0.10.0".to_owned());
    config.catalog_url = "http://127.0.0.1:1/latest.json".to_owned();
    config.allow_http_loopback = true;
    let store = FsStore::new(dir.path().to_path_buf(), "0.10.0".to_owned()).expect("store");
    let updater = Updater::new(config, store).expect("updater");

    // Both calls run on this thread before the spawned install task is polled,
    // so the first still holds the pre-spawn `starting` flag (B-04 race).
    updater
        .start_install("0.10.1", false)
        .expect("first install starts");
    let second = updater.start_install("0.10.1", false);
    assert!(
        matches!(second, Err(InstallStartError::Running)),
        "the second concurrent install must be refused 409, got {second:?}"
    );

    // Let the background task record its catalog failure; the slot frees again.
    for _ in 0..250 {
        let progress = updater.progress();
        if matches!(progress.phase, Phase::Error) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(updater.progress().phase, Phase::Error);
}

#[test]
fn the_master_switch_flips_without_touching_the_network() {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = UpdaterConfig::production("0.10.0".to_owned());
    let store = FsStore::new(dir.path().to_path_buf(), "0.10.0".to_owned()).expect("store");
    let updater = Updater::new(config, store).expect("updater");
    assert!(updater.auto_update_enabled());
    updater.set_auto_update(false);
    assert!(!updater.auto_update_enabled());
    updater.set_auto_update(true);
    assert!(updater.auto_update_enabled());
}
