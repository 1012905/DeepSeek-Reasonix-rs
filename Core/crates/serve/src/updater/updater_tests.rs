//! Security-branch tests for the updater: verification, digest, downgrade
//! guard, host boundary, staging cleanup, and backup rollback.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::collections::HashMap;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::updater::manifest::{Manifest, current_platform_key, parse};
use crate::updater::store::{FsStore, InstallSystem, StoreError};
use crate::updater::transport::{
    CatalogResponse, ConnectError, Transport, TransportError, connect_refusal, digest_hex,
    host_allowed, untrusted_chain, validate_url,
};
use crate::updater::verify::{verify_trusted_comment, verify_with, verify_with_file};
use crate::updater::{
    CODE_WITHDRAWAL_UNCONFIRMED, CODE_WITHDRAWN, InstallStartError, Phase, Updater, UpdaterConfig,
    VersionHubBody, WithdrawnBody, downgrade_refused, version_entry,
};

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

fn sign(pub_key: &[u8; 32], kp: &Ed25519KeyPair, msg: &[u8], file: &str) -> Vec<u8> {
    sign_with_comment(
        pub_key,
        kp,
        msg,
        &format!("timestamp:1700000000\tfile:{file}\tsigned"),
    )
}

/// Builds a `.minisig` body the way `minisign -S` does. `comment` is the text
/// after the `trusted comment: ` label, and it is that unlabelled text — not the
/// whole line — that the global signature covers. Getting this wrong used to
/// mirror the same mistake in `verify.rs`, and the two then agreed with each
/// other while refusing every published release; `verify_trusted_comment` is the
/// seam that keeps them honest against the real fixtures in `testdata/minisig/`.
fn sign_with_comment(
    pub_key: &[u8; 32],
    kp: &Ed25519KeyPair,
    msg: &[u8],
    comment: &str,
) -> Vec<u8> {
    let mut sig_body = Vec::new();
    sig_body.extend_from_slice(&0x6445u16.to_le_bytes());
    sig_body.extend_from_slice(&u64::from_le_bytes(pub_key[..8].try_into().unwrap()).to_le_bytes());
    let sig = kp.sign(msg);
    sig_body.extend_from_slice(sig.as_ref());
    let mut global = Vec::new();
    global.extend_from_slice(&sig_body[10..]);
    global.extend_from_slice(comment.as_bytes());
    let comment_sig = kp.sign(&global);
    let mut out = String::from("untrusted comment: test signature\n");
    out.push_str(&BASE64.encode(&sig_body));
    out.push('\n');
    out.push_str("trusted comment: ");
    out.push_str(comment);
    out.push('\n');
    out.push_str(&BASE64.encode(comment_sig.as_ref()));
    out.into_bytes()
}

/// A catalog whose platform entry matches the host running the test, so the
/// install path resolves on Windows, Linux, and macOS alike.
pub(crate) fn host_platform_manifest(
    base: &str,
    asset: &str,
    sha256: String,
    size: u64,
) -> serde_json::Value {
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
    let sig = sign(&pub_key, &kp, msg, "app.bin");
    verify_with(&pub_text, msg, &sig).expect("valid fixture must verify");
}

/// The tie that keeps this file's signer and `verify.rs` from agreeing with each
/// other again: the synthetic signature is fed to the very seam that accepts the
/// published release signatures under `testdata/minisig/`. If either side
/// reintroduces the `trusted comment: ` label into the signed message, this fails
/// even though `a_valid_signature_roundtrips` would still pass.
#[test]
fn the_synthetic_signer_passes_the_real_release_comment_leg() {
    let (pub_text, pub_key, kp) = keypair();
    let sig = sign(
        &pub_key,
        &kp,
        b"artifact bytes",
        "ReasonixStudio-linux-amd64.deb",
    );
    verify_trusted_comment(&pub_text, &sig)
        .expect("the fixture signer must satisfy the leg a published signature satisfies");
}

#[test]
fn a_signature_over_the_right_bytes_and_the_wrong_name_is_refused() {
    let (pub_text, pub_key, kp) = keypair();
    let msg = b"bundle bytes";
    let sig = sign(&pub_key, &kp, msg, "app.bin");
    verify_with_file(&pub_text, msg, &sig, "app.bin").expect("the bound name verifies");
    let err = verify_with_file(&pub_text, msg, &sig, "other.bin").unwrap_err();
    assert!(
        err.to_string().contains("different file"),
        "refused for the wrong reason: {err}"
    );
    // The unbound form still takes it, which is exactly why the install path
    // must not use it.
    verify_with(&pub_text, msg, &sig).expect("no name, no binding");
}

#[test]
fn a_signature_that_attests_no_file_name_is_refused_when_bound() {
    let (pub_text, pub_key, kp) = keypair();
    let msg = b"bundle bytes";
    let sig = sign_with_comment(&pub_key, &kp, msg, "timestamp:1700000000");
    verify_with(&pub_text, msg, &sig).expect("both legs pass on an unattesting comment");
    let err = verify_with_file(&pub_text, msg, &sig, "app.bin").unwrap_err();
    assert!(
        err.to_string().contains("no file name"),
        "refused for the wrong reason: {err}"
    );
}

/// A comment that is present but empty is a valid minisign comment, not a
/// malformed one: the label is framing, and the signed body is the empty string.
#[test]
fn an_empty_trusted_comment_verifies_and_attests_nothing() {
    let (pub_text, pub_key, kp) = keypair();
    let msg = b"bundle bytes";
    let sig = sign_with_comment(&pub_key, &kp, msg, "");
    verify_trusted_comment(&pub_text, &sig).expect("an empty comment is still a signed comment");
    let err = verify_with_file(&pub_text, msg, &sig, "app.bin").unwrap_err();
    assert!(
        err.to_string().contains("no file name"),
        "refused for the wrong reason: {err}"
    );
}

/// A comment line without its label is a format error, not an empty comment: the
/// `starts_with` gate still refuses it, so nothing here silently accepts it.
#[test]
fn a_trusted_comment_without_its_label_is_refused() {
    let (pub_text, pub_key, kp) = keypair();
    let msg = b"bundle bytes";
    let sig = String::from_utf8(sign_with_comment(&pub_key, &kp, msg, "timestamp:1")).unwrap();
    let unlabelled = sig.replace("trusted comment: timestamp:1", "timestamp:1");
    assert_ne!(sig, unlabelled, "the label was not where this expects it");
    let err = verify_with(&pub_text, msg, unlabelled.as_bytes()).unwrap_err();
    assert!(
        err.to_string().contains("bad trusted comment"),
        "refused for the wrong reason: {err}"
    );
}

/// The key id comparison is what makes a half-applied rotation fail closed, so it
/// gets its own assertion instead of riding along with `a_foreign_public_key`.
#[test]
fn a_signature_from_a_key_with_another_id_is_refused_by_id() {
    let (pub_text, _, _) = keypair();
    let (_, other_pub, other) = {
        let kp = Ed25519KeyPair::from_seed_unchecked(&[42u8; 32]).expect("third keypair");
        let bytes: [u8; 32] = kp.public_key().as_ref().try_into().expect("pub key");
        ("unused", bytes, kp)
    };
    let sig = sign(&other_pub, &other, b"msg", "app.bin");
    let err = verify_with(&pub_text, b"msg", &sig).unwrap_err();
    assert!(
        err.to_string().contains("key id mismatch"),
        "refused for the wrong reason: {err}"
    );
}

#[test]
fn a_tampered_artifact_is_rejected_by_signature() {
    let (pub_text, pub_key, kp) = keypair();
    let sig = sign(&pub_key, &kp, b"original bytes", "app.bin");
    let tampered = b"tampered bytes";
    assert!(verify_with(&pub_text, tampered, &sig).is_err());
}

#[test]
fn a_tampered_signature_is_rejected() {
    let (pub_text, pub_key, kp) = keypair();
    let msg = b"artifact bytes";
    let mut sig = sign(&pub_key, &kp, msg, "app.bin");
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
    let sig = sign(&other_pub, &other, b"msg", "app.bin");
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
fn the_retired_numbering_is_not_read_as_a_downgrade() {
    assert!(!downgrade_refused("1.0.0-alpha.4", "1.0.3", false));
    assert!(!downgrade_refused("1.0.0-alpha.5", "1.0.3", false));
    assert!(downgrade_refused("1.0.0-alpha.3", "1.0.3", false));
    assert!(!downgrade_refused("1.0.0-alpha.3", "1.0.3", true));
}

#[test]
fn host_allow_list_blocks_foreign_and_spoofed_hosts() {
    assert!(host_allowed("github.com"));
    // The channel documents are served off the branch, so their host is dialable.
    assert!(host_allowed("raw.githubusercontent.com"));
    assert!(host_allowed("objects.githubusercontent.com"));
    assert!(host_allowed("release-assets.githubusercontent.com"));
    assert!(!host_allowed("evil.com"));
    assert!(!host_allowed("github.com.evil.com"));
    assert!(!host_allowed("notgithub.com"));
    assert!(!host_allowed("gist.githubusercontent.com"));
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

/// One scripted mirror answer: a status line, an optional redirect target, and
/// a body.
#[derive(Clone)]
struct Reply {
    status: &'static str,
    location: Option<String>,
    body: Vec<u8>,
}

fn served(body: &[u8]) -> Reply {
    Reply {
        status: if body.is_empty() {
            "404 Not Found"
        } else {
            "200 OK"
        },
        location: None,
        body: body.to_vec(),
    }
}

fn moved(to: &str) -> Reply {
    Reply {
        status: "302 Found",
        location: Some(to.to_owned()),
        body: Vec::new(),
    }
}

fn not_found() -> Reply {
    Reply {
        status: "404 Not Found",
        location: None,
        body: Vec::new(),
    }
}

/// A loopback mirror that answers each request from `resolve(path)`, read per
/// request so a test can publish a route after the mirror is listening.
async fn mirror_serving(resolve: std::sync::Arc<dyn Fn(&str) -> Reply + Send + Sync>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let resolve = resolve.clone();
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
                    .split('?')
                    .next()
                    .unwrap_or("/")
                    .to_owned();
                let reply = resolve(&path);
                let mut response = format!("HTTP/1.1 {}\r\n", reply.status);
                if let Some(location) = &reply.location {
                    response.push_str(&format!("Location: {location}\r\n"));
                }
                response.push_str(&format!(
                    "Content-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.body.len()
                ));
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.write_all(&reply.body).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    format!("http://{addr}")
}

/// The drill's file table: every path answers from whatever the test has
/// published under it at request time.
async fn static_mirror(
    files: std::sync::Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>>,
) -> String {
    mirror_serving(std::sync::Arc::new(move |path: &str| {
        let guard = files.lock().expect("mirror lock");
        match guard.get(path) {
            Some(body) => served(body),
            None => not_found(),
        }
    }))
    .await
}

/// A fixed route table, for the cases that publish nothing afterwards.
async fn route_mirror(routes: HashMap<String, Reply>) -> String {
    let table = std::sync::Arc::new(std::sync::Mutex::new(routes));
    mirror_serving(std::sync::Arc::new(move |path: &str| {
        table
            .lock()
            .expect("mirror lock")
            .get(path)
            .cloned()
            .unwrap_or_else(not_found)
    }))
    .await
}

#[tokio::test]
async fn local_mirror_drill_downloads_verifies_swaps_and_reports_health() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (pub_text, pub_key, kp) = keypair();
    let asset = b"Reasonix Studio (Rust) 0.10.1 portable bundle bytes";
    let sha = digest_hex(asset);
    let signature = sign(&pub_key, &kp, asset, "app.bin");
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
    config.index_url = format!("{base}/studio-versions.json");
    config.allow_http_loopback = true;
    config.public_key = Some(pub_text);
    let store = FsStore::new(dir.path().to_path_buf(), "0.10.0".to_owned()).expect("store");
    let updater = Updater::new(config, store).expect("updater");

    let hub = updater.versions_hub("").await;
    assert_eq!(hub.latest, "0.10.1");
    assert!(hub.newer);

    updater
        .start_install("0.10.1", false, releases(""))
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
        .commit_restart("0.10.1", false, 0)
        .expect("restart commit");
}

#[tokio::test]
async fn an_install_on_the_retired_numbering_is_offered_the_next_alpha() {
    let dir = tempfile::tempdir().expect("temp dir");
    let files: std::sync::Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>> =
        std::sync::Arc::new(std::sync::Mutex::new(HashMap::new()));
    let base = static_mirror(files.clone()).await;

    let mut latest = host_platform_manifest(&base, "app.bin", "a".repeat(64), 1);
    latest["version"] = serde_json::Value::String("1.0.0-alpha.5".to_owned());
    files.lock().expect("mirror lock").insert(
        "/latest.json".to_owned(),
        serde_json::to_vec(&latest).unwrap(),
    );

    let mut config = UpdaterConfig::production("1.0.3".to_owned());
    config.catalog_url = format!("{base}/latest.json");
    config.index_url = format!("{base}/studio-versions.json");
    config.allow_http_loopback = true;
    let store = FsStore::new(dir.path().to_path_buf(), "1.0.3".to_owned()).expect("store");
    let updater = Updater::new(config, store).expect("updater");

    let hub = updater.versions_hub("").await;
    assert_eq!(hub.current, "1.0.3");
    assert_eq!(hub.latest, "1.0.0-alpha.5");
    assert!(hub.newer, "a 1.0.3 install must be offered the next alpha");
}

#[tokio::test]
async fn a_sha256_mismatch_keeps_the_old_copy_and_cleans_staging() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (pub_text, pub_key, kp) = keypair();
    let asset = b"0.10.1 bundle bytes that fail the catalog digest";
    let signature = sign(&pub_key, &kp, asset, "app.bin");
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
    config.index_url = format!("{base}/studio-versions.json");
    config.allow_http_loopback = true;
    config.public_key = Some(pub_text);
    let store = FsStore::new(dir.path().to_path_buf(), "0.10.0".to_owned()).expect("store");
    let updater = Updater::new(config, store).expect("updater");

    updater
        .start_install("0.10.1", false, releases(""))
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

/// A signature that is valid, from the right key, over the right bytes, and for
/// a *different* artifact is refused by the install pipeline rather than swapped
/// in. This is the whole point of the `file:` leg: a release that carries one
/// build under two asset names cannot have the second one installed as the first.
#[tokio::test]
async fn a_signature_made_for_another_artifact_name_refuses_the_install() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (pub_text, pub_key, kp) = keypair();
    let asset = b"0.10.1 bundle bytes with a signature for somebody else";
    let sha = digest_hex(asset);
    // Signed over these exact bytes, attesting to the name the release would have
    // used before it was renamed.
    let signature = sign(&pub_key, &kp, asset, "app-previous.bin");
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
    files.lock().expect("mirror lock").insert(
        "/latest.json".to_owned(),
        serde_json::to_vec(&host_platform_manifest(&base, "app.bin", sha, size)).unwrap(),
    );

    let mut config = UpdaterConfig::production("0.10.0".to_owned());
    config.catalog_url = format!("{base}/latest.json");
    config.index_url = format!("{base}/studio-versions.json");
    config.allow_http_loopback = true;
    config.public_key = Some(pub_text);
    let store = FsStore::new(dir.path().to_path_buf(), "0.10.0".to_owned()).expect("store");
    let updater = Updater::new(config, store).expect("updater");

    updater
        .start_install("0.10.1", false, releases(""))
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
    assert!(
        progress
            .err
            .as_deref()
            .unwrap_or_default()
            .contains("different file"),
        "refused for the wrong reason: {:?}",
        progress.err
    );
    // Nothing landed, and staging holds no half package.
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
    config.index_url = "http://127.0.0.1:1/studio-versions.json".to_owned();
    config.allow_http_loopback = true;
    let store = FsStore::new(dir.path().to_path_buf(), "0.10.0".to_owned()).expect("store");
    let updater = Updater::new(config, store).expect("updater");

    updater
        .start_install("0.10.1", false, releases(""))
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
    let hub = updater.versions_hub("").await;
    assert_eq!(hub.current, "0.10.0");
    assert!(hub.err.is_some());
    assert_eq!(hub.err_code, Some("update.catalog_unreachable"));
    assert!(!hub.newer);
    assert!(hub.latest.is_empty());
}

#[tokio::test]
async fn a_hold_naming_the_running_build_reads_as_held_and_not_stale() {
    let (updater, _dir) = hub_at("2.0.0", Some("2.1.0")).await;
    let hub = updater.versions_hub("2.0.0").await;
    assert_eq!(hub.pinned, "2.0.0");
    assert!(!hub.stale_pin, "the hold names the build that runs");
    assert!(hub.newer, "a hold suppresses installing, never knowing");
}

#[tokio::test]
async fn a_hold_naming_another_build_is_reported_stale() {
    let (updater, _dir) = hub_at("2.0.0", Some("2.1.0")).await;
    let hub = updater.versions_hub("1.25.1").await;
    assert_eq!(hub.pinned, "1.25.1");
    assert!(hub.stale_pin, "nothing runs the release the hold names");
}

#[tokio::test]
async fn a_hold_is_stated_and_judged_when_the_catalog_cannot_be_read() {
    let (updater, _dir) = hub_at("2.0.0", None).await;
    let held = updater.versions_hub("2.0.0").await;
    assert!(held.err.is_some(), "the read still failed: {held:?}");
    assert_eq!(held.pinned, "2.0.0", "an unreachable catalog hides nothing");
    assert!(!held.stale_pin);
    let stale = updater.versions_hub("1.25.1").await;
    assert_eq!(stale.pinned, "1.25.1");
    assert!(
        stale.stale_pin,
        "stale or current is decidable without the network"
    );
}

#[tokio::test]
async fn releasing_a_hold_is_visible_on_the_very_next_read() {
    let (updater, _dir) = hub_at("2.0.0", Some("2.1.0")).await;
    let held = updater.versions_hub("2.0.0").await;
    let released = updater.versions_hub("").await;
    assert_eq!(
        released.pinned, "",
        "a cached catalog must not freeze the hold"
    );
    assert!(!released.stale_pin);
    assert_eq!(released.latest, held.latest, "only the hold changed");
    assert!(released.newer);
}

/// One kernel against one mirror: the channel manifest at `/latest.json`, the
/// rollback index at `/studio-versions.json`, and nothing else until the case
/// publishes it. The config stays open until `updater` runs so a case can sign
/// with the fixture key, and every route is served from one live table so a
/// release can be published after the mirror is listening.
pub(crate) struct Mirror {
    pub(crate) files: std::sync::Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>>,
    pub(crate) base: String,
    pub(crate) dir: tempfile::TempDir,
    pub(crate) config: UpdaterConfig,
}

impl Mirror {
    pub(crate) async fn open(
        current: &str,
        latest: Option<serde_json::Value>,
        index: Option<serde_json::Value>,
    ) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let files: std::sync::Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>> =
            std::sync::Arc::new(std::sync::Mutex::new(HashMap::new()));
        let mut mirror = Self {
            base: static_mirror(files.clone()).await,
            files,
            dir,
            config: UpdaterConfig::production(current.to_owned()),
        };
        if let Some(doc) = latest {
            mirror.json("/latest.json", &doc);
        }
        if let Some(doc) = index {
            mirror.json("/studio-versions.json", &doc);
        }
        mirror.config.catalog_url = format!("{}/latest.json", mirror.base);
        mirror.config.index_url = format!("{}/studio-versions.json", mirror.base);
        mirror.config.allow_http_loopback = true;
        mirror
    }

    /// Publishes one document under its mirror path.
    pub(crate) fn json(&mut self, path: &str, doc: &serde_json::Value) {
        self.bytes(path, serde_json::to_vec(doc).expect("encode"));
    }

    /// Publishes raw bytes: an artifact, its signature, or a release's notes.
    pub(crate) fn bytes(&mut self, path: &str, body: Vec<u8>) {
        self.files
            .lock()
            .expect("mirror lock")
            .insert(path.to_owned(), body);
    }

    pub(crate) fn updater(&self) -> std::sync::Arc<Updater> {
        let store = FsStore::new(
            self.dir.path().to_path_buf(),
            self.config.current_version.clone(),
        )
        .expect("store");
        Updater::new(self.config.clone(), store).expect("updater")
    }
}

/// An updater at a mirror publishing `latest`, or at a channel that answers
/// nothing for that release when `latest` is none. No index is published, which
/// is the state a channel that has never withdrawn a release is in.
async fn hub_at(
    current: &str,
    latest: Option<&str>,
) -> (std::sync::Arc<Updater>, tempfile::TempDir) {
    let doc = latest.map(|version| {
        let mut doc = host_platform_manifest("http://127.0.0.1:1", "app.bin", "a".repeat(64), 1);
        doc["version"] = serde_json::Value::String(version.to_owned());
        doc
    });
    let mirror = Mirror::open(current, doc, None).await;
    (mirror.updater(), mirror.dir)
}

/// One published release row: its own `latest.json` under the mirror at the
/// path a release of that version actually uses, and its notes asset when the
/// publisher shipped one.
pub(crate) fn index_row(
    base: &str,
    version: &str,
    published_at: &str,
    notes: Option<&str>,
) -> serde_json::Value {
    let mut row = serde_json::json!({
        "version": version,
        "tag": format!("studio-v{version}"),
        "channel": "stable",
        "publishedAt": published_at,
        "manifest": format!("{base}/v{version}/latest.json"),
    });
    if let Some(url) = notes {
        row["notes"] = serde_json::Value::String(url.to_owned());
    }
    row
}

/// The same row pulled after publication, with the publisher's reason. A pulled
/// release keeps every field it was published with, which is why the listing has
/// to consult the withdrawal rather than the row.
pub(crate) fn withdrawn_row(mut row: serde_json::Value, reason: &str) -> serde_json::Value {
    row["reason"] = serde_json::Value::String(reason.to_owned());
    row["withdrawnAt"] = serde_json::json!("2026-12-09T00:00:00Z");
    row
}

pub(crate) fn index_doc(
    versions: Vec<serde_json::Value>,
    withdrawn: Vec<serde_json::Value>,
) -> serde_json::Value {
    serde_json::json!({
        "schemaVersion": 1,
        "updatedAt": "2026-12-10T00:00:00Z",
        "versions": versions,
        "withdrawn": withdrawn,
    })
}

/// Publishes `bundle` as release `version` on the mirror: the artifact, its
/// signature and the immutable manifest an index row points at, under the fixture
/// key the mirror's own config is switched to sign with. The index rows stay the
/// caller's, since which releases the panel lists is a different question from
/// what a rollback installs.
pub(crate) fn publish_bundle(mirror: &mut Mirror, version: &str, bundle: &[u8]) {
    let (pub_text, pub_key, kp) = keypair();
    let asset = format!("v{version}/app.bin");
    mirror.bytes(&format!("/{asset}"), bundle.to_vec());
    mirror.bytes(
        &format!("/{asset}.minisig"),
        sign(&pub_key, &kp, bundle, "app.bin"),
    );
    let mut manifest = host_platform_manifest(
        &mirror.base,
        &asset,
        digest_hex(bundle),
        bundle.len() as u64,
    );
    manifest["version"] = serde_json::Value::String(version.to_owned());
    mirror.json(&format!("/v{version}/latest.json"), &manifest);
    mirror.config.public_key = Some(pub_text);
}

/// The hold a pipeline case hands the install: an in-memory release, because those
/// cases are about the move rather than the config a hold lives in.
pub(crate) fn releases(hold: &str) -> std::sync::Arc<dyn crate::updater::pin::VersionHold> {
    std::sync::Arc::new(HeldRelease(std::sync::Mutex::new(hold.to_owned())))
}

struct HeldRelease(std::sync::Mutex<String>);

impl crate::updater::pin::VersionHold for HeldRelease {
    fn held(&self) -> String {
        self.0.lock().expect("hold lock").clone()
    }

    fn set_held(&self, release: &str) -> Result<(), reasonix_config::SaveError> {
        *self.0.lock().expect("hold lock") = release.to_owned();
        Ok(())
    }
}

/// Waits for a spawned install to reach a phase that will not move again.
async fn settled(updater: &std::sync::Arc<Updater>) -> crate::updater::UpdateProgressBody {
    for _ in 0..250 {
        let progress = updater.progress();
        if matches!(
            progress.phase,
            Phase::Ready | Phase::Error | Phase::Cancelled
        ) {
            return progress;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    updater.progress()
}

/// The versions the panel was handed, as `version:current:older` triples.
fn listed(hub: &VersionHubBody) -> Vec<String> {
    hub.versions
        .iter()
        .map(|row| format!("{}:{}", row.version, row.current))
        .collect()
}

#[tokio::test]
async fn the_history_rows_carry_their_own_dates_instead_of_the_channels() {
    let mut mirror = Mirror::open(
        "0.10.0",
        Some(host_platform_manifest(
            "http://127.0.0.1:1",
            "app.bin",
            "a".repeat(64),
            1,
        )),
        None,
    )
    .await;
    // Oldest first, so the order on the wire can only come from the kernel. Each
    // date is the release's own; the channel manifest states one date for itself.
    mirror.json(
        "/studio-versions.json",
        &index_doc(
            vec![
                index_row(&mirror.base, "0.9.0", "2026-10-01T00:00:00Z", Some("n.md")),
                index_row(&mirror.base, "0.10.0", "2026-11-20T00:00:00Z", None),
                index_row(&mirror.base, "0.10.1", "2026-12-05T00:00:00Z", Some("n.md")),
            ],
            Vec::new(),
        ),
    );
    let updater = mirror.updater();
    let hub = updater.versions_hub("").await;

    assert_eq!(
        listed(&hub),
        vec!["0.10.1:false", "0.10.0:true", "0.9.0:false"],
        "newest first, with the running build flagged rather than repeated"
    );
    let dates: Vec<&str> = hub
        .versions
        .iter()
        .map(|row| row.published_at.as_str())
        .collect();
    assert_eq!(
        dates,
        vec![
            "2026-12-05T00:00:00Z",
            "2026-11-20T00:00:00Z",
            "2026-10-01T00:00:00Z"
        ],
        "a history row states its own publication, never the channel's"
    );
    let tags: Vec<&str> = hub.versions.iter().map(|row| row.tag.as_str()).collect();
    assert_eq!(
        tags,
        vec!["studio-v0.10.1", "studio-v0.10.0", "studio-v0.9.0"]
    );
    let notes: Vec<bool> = hub.versions.iter().map(|row| row.has_notes).collect();
    assert_eq!(
        notes,
        vec![true, false, true],
        "a release ships notes or it does not, per row"
    );
    let older: Vec<bool> = hub.versions.iter().map(|row| row.older).collect();
    assert_eq!(
        older,
        vec![false, false, true],
        "older marks the releases this build moved past, never the one running"
    );
    assert_eq!(hub.latest, "0.10.1");
    assert!(hub.newer);
    assert!(hub.withdrawn.is_none());
}

#[tokio::test]
async fn a_running_build_the_index_does_not_carry_still_gets_its_row() {
    let mut mirror = Mirror::open(
        "0.10.2",
        Some(host_platform_manifest(
            "http://127.0.0.1:1",
            "app.bin",
            "a".repeat(64),
            1,
        )),
        None,
    )
    .await;
    mirror.json(
        "/studio-versions.json",
        &index_doc(
            vec![
                index_row(&mirror.base, "0.10.1", "2026-12-05T00:00:00Z", None),
                index_row(&mirror.base, "0.9.0", "2026-10-01T00:00:00Z", None),
            ],
            Vec::new(),
        ),
    );
    let updater = mirror.updater();
    let hub = updater.versions_hub("").await;

    assert_eq!(
        listed(&hub),
        vec!["0.10.2:true", "0.10.1:false", "0.9.0:false"]
    );
    let running = &hub.versions[0];
    assert!(
        running.tag.is_empty() && running.published_at.is_empty() && !running.has_notes,
        "a build nobody published states nothing the index did not say: {running:?}"
    );
}

#[tokio::test]
async fn a_withdrawn_running_release_is_named_with_its_reason() {
    let mut mirror = Mirror::open(
        "0.10.0",
        Some(host_platform_manifest(
            "http://127.0.0.1:1",
            "app.bin",
            "a".repeat(64),
            1,
        )),
        None,
    )
    .await;
    let listed_row = index_row(&mirror.base, "0.10.0", "2026-11-20T00:00:00Z", None);
    let pulled = withdrawn_row(listed_row.clone(), "crash on launch for Windows");
    mirror.json(
        "/studio-versions.json",
        &index_doc(
            vec![
                index_row(&mirror.base, "0.10.1", "2026-12-05T00:00:00Z", None),
                listed_row,
            ],
            vec![pulled],
        ),
    );
    let updater = mirror.updater();
    let hub = updater.versions_hub("").await;

    let gone = hub
        .withdrawn
        .as_ref()
        .expect("the running build was pulled");
    assert_eq!(gone.version, "0.10.0");
    assert_eq!(gone.reason, "crash on launch for Windows");
    // Withdrawal beats listing: the pulled row is not the panel's history entry,
    // yet the running build is never absent from it either.
    assert_eq!(listed(&hub), vec!["0.10.1:false", "0.10.0:true"]);
    assert!(
        hub.versions[1].published_at.is_empty(),
        "the appended row states nothing the withdrawn entry carried"
    );
}

#[tokio::test]
async fn a_withdrawn_release_is_never_the_offer_and_never_installs() {
    let mut mirror = Mirror::open(
        "0.10.0",
        Some(host_platform_manifest(
            "http://127.0.0.1:1",
            "app.bin",
            "a".repeat(64),
            1,
        )),
        None,
    )
    .await;
    // The channel still points at the release the publisher pulled, which is the
    // state a manifest left behind by a bad publish is in.
    mirror.json(
        "/studio-versions.json",
        &index_doc(
            vec![
                index_row(&mirror.base, "0.10.1", "2026-12-05T00:00:00Z", None),
                index_row(&mirror.base, "0.10.0", "2026-11-20T00:00:00Z", None),
            ],
            vec![withdrawn_row(
                index_row(&mirror.base, "0.10.1", "2026-12-05T00:00:00Z", None),
                "signed by the wrong key",
            )],
        ),
    );
    let updater = mirror.updater();

    let hub = updater.versions_hub("").await;
    assert_eq!(hub.latest, "0.10.0", "nothing pulled is ever the newest");
    assert!(!hub.newer, "a withdrawn release is not an offer");
    assert_eq!(
        listed(&hub),
        vec!["0.10.0:true"],
        "the pulled release is not offered as history either"
    );
    assert!(hub.withdrawn.is_none(), "the running build was not pulled");

    updater
        .start_install("0.10.1", false, releases(""))
        .expect("install starts");
    let progress = settled(&updater).await;
    assert_eq!(progress.phase, Phase::Error);
    assert_eq!(progress.code.as_deref(), Some("update.withdrawn"));
    assert!(
        !mirror
            .dir
            .path()
            .join("current")
            .join("0.10.1.artifact")
            .exists(),
        "a pulled release must not reach the active slot"
    );
    assert!(
        mirror
            .dir
            .path()
            .join("staging")
            .read_dir()
            .expect("staging")
            .next()
            .is_none(),
        "no download was started, so nothing to clean"
    );
}

#[tokio::test]
async fn a_rollback_installs_the_release_it_named_not_the_channels() {
    let (pub_text, pub_key, kp) = keypair();
    let mut mirror = Mirror::open(
        "0.10.0",
        Some(host_platform_manifest(
            "http://127.0.0.1:1",
            "app.bin",
            "a".repeat(64),
            1,
        )),
        None,
    )
    .await;
    // The channel's own bundle is deliberately unreadable: an install that
    // resolved through `latest.json` instead of the named release fails here
    // rather than quietly moving the machine onto the newest build.
    let older = b"Reasonix Studio (Rust) 0.9.0 rollback bundle bytes".to_vec();
    let older_sha = digest_hex(&older);
    let older_sig = sign(&pub_key, &kp, &older, "app.bin");
    mirror.bytes("/v0.9.0/app.bin", older.clone());
    mirror.bytes("/v0.9.0/app.bin.minisig", older_sig);
    let mut older_manifest = host_platform_manifest(&mirror.base, "v0.9.0/app.bin", older_sha, 1);
    older_manifest["version"] = serde_json::Value::String("0.9.0".to_owned());
    older_manifest["platforms"][current_platform_key()]["size"] =
        serde_json::json!(older.len() as u64);
    mirror.json("/v0.9.0/latest.json", &older_manifest);
    mirror.json(
        "/studio-versions.json",
        &index_doc(
            vec![
                index_row(&mirror.base, "0.10.0", "2026-11-20T00:00:00Z", None),
                index_row(&mirror.base, "0.9.0", "2026-10-01T00:00:00Z", None),
            ],
            Vec::new(),
        ),
    );
    mirror.config.public_key = Some(pub_text);
    let updater = mirror.updater();

    updater
        .start_install("0.9.0", true, releases(""))
        .expect("install starts");
    let progress = settled(&updater).await;
    assert_eq!(
        progress.phase,
        Phase::Ready,
        "code={:?} err={:?}",
        progress.code,
        progress.err
    );
    assert_eq!(progress.version, "0.9.0");
    assert_eq!(
        std::fs::read(mirror.dir.path().join("current").join("0.9.0.artifact")).expect("bundle"),
        older,
        "the release that was asked for is the release that runs"
    );
    assert!(
        !mirror
            .dir
            .path()
            .join("current")
            .join("0.10.1.artifact")
            .exists(),
        "the channel build must not be staged by a rollback"
    );
    let last = updater.health().last.expect("recorded outcome");
    assert_eq!(
        (last.outcome.as_str(), last.version.as_str()),
        ("success", "0.9.0")
    );
}

#[tokio::test]
async fn a_release_absent_from_both_documents_is_refused_by_name() {
    let mut mirror = Mirror::open(
        "0.9.0",
        Some(host_platform_manifest(
            "http://127.0.0.1:1",
            "app.bin",
            "a".repeat(64),
            1,
        )),
        None,
    )
    .await;
    mirror.json(
        "/studio-versions.json",
        &index_doc(
            vec![index_row(
                &mirror.base,
                "0.10.0",
                "2026-11-20T00:00:00Z",
                None,
            )],
            Vec::new(),
        ),
    );
    let updater = mirror.updater();
    let hub = updater.versions_hub("").await;
    assert_eq!(hub.latest, "0.10.0", "nothing published is the newest");

    // A name neither the index nor the channel carries resolves to nothing:
    // silently installing the channel build would move the machine somewhere the
    // caller never asked for.
    let err = updater
        .manifest_for("0.7.0")
        .await
        .expect_err("unpublished target");
    assert_eq!(err.code(), "update.not_published");
}

#[tokio::test]
async fn a_row_naming_another_releases_manifest_resolves_to_neither() {
    let mut mirror = Mirror::open("0.9.0", None, None).await;
    let row = index_row(&mirror.base, "0.9.0", "2026-10-01T00:00:00Z", None);
    mirror.json("/studio-versions.json", &index_doc(vec![row], Vec::new()));
    // A mis-published row: the tag it names holds a different release's manifest.
    let mut misfiled = host_platform_manifest(&mirror.base, "v0.9.0/app.bin", "a".repeat(64), 1);
    misfiled["version"] = serde_json::Value::String("0.11.0".to_owned());
    mirror.json("/v0.9.0/latest.json", &misfiled);
    let updater = mirror.updater();

    let err = updater
        .manifest_for("0.9.0")
        .await
        .expect_err("a manifest that contradicts its index row is refused");
    assert_eq!(err.code(), "update.manifest_mismatch");
}

#[tokio::test]
async fn an_unreadable_index_keeps_the_panel_intact_and_names_itself_as_unconfirmed() {
    let mut mirror = Mirror::open(
        "0.9.0",
        Some(host_platform_manifest(
            "http://127.0.0.1:1",
            "app.bin",
            "a".repeat(64),
            1,
        )),
        None,
    )
    .await;
    // The route exists and answers, with something that is not an index at all.
    mirror.bytes(
        "/studio-versions.json",
        b"a github page, not a json list".to_vec(),
    );
    let updater = mirror.updater();
    let hub = updater.versions_hub("").await;

    // What this machine holds stays true: a garbage body says nothing about the
    // channel manifest's own rows, so the panel is not degraded by it.
    assert_eq!(
        listed(&hub),
        vec!["0.9.0:true", "0.10.1:false"],
        "the channel's own two rows"
    );
    assert_eq!(hub.latest, "0.10.1");
    assert!(hub.newer);
    assert!(
        hub.withdrawn.is_none(),
        "a hub that never saw an index does not invent a withdrawal list: {hub:?}"
    );
    // And the failed read says so, as itself: not silence, and not a withdrawal —
    // only one of those two is a reason to stop offering the build forever.
    assert!(
        hub.err.is_some(),
        "an index that did not answer is reported, not folded into the channel's rows: {hub:?}"
    );
    assert_eq!(
        hub.err_code,
        Some(CODE_WITHDRAWAL_UNCONFIRMED),
        "the refusal names the failed read: {hub:?}"
    );
    assert_ne!(
        hub.err_code,
        Some(CODE_WITHDRAWN),
        "a read that could not check is not the publisher pulling the release"
    );
    // The refusal lands before any row lookup, so a version neither document
    // lists is refused for the unconfirmed read rather than reported as never
    // published: the machine cannot tell which of the two it is until it can read.
    let err = updater
        .manifest_for("0.8.0")
        .await
        .expect_err("an unreadable index does not license an install");
    assert_eq!(err.code(), CODE_WITHDRAWAL_UNCONFIRMED);
}

#[tokio::test]
async fn the_history_row_whose_index_lists_notes_answers_the_notes_read() {
    let mut mirror = Mirror::open(
        "0.9.0",
        Some(host_platform_manifest(
            "http://127.0.0.1:1",
            "app.bin",
            "a".repeat(64),
            1,
        )),
        None,
    )
    .await;
    // The channel manifest carries no notes at all, so anything the history read
    // returns can only have come from the index row's own asset.
    let url = format!("{}/v0.10.0/notes.md", mirror.base);
    mirror.json(
        "/studio-versions.json",
        &index_doc(
            vec![index_row(
                &mirror.base,
                "0.10.0",
                "2026-11-20T00:00:00Z",
                Some(&url),
            )],
            Vec::new(),
        ),
    );
    mirror.bytes(
        "/v0.10.0/notes.md",
        b"# 0.10.0\n\nFixed the updater.\n".to_vec(),
    );
    let updater = mirror.updater();

    let hub = updater.versions_hub("").await;
    assert_eq!(
        hub.versions.first().map(|row| row.has_notes),
        Some(true),
        "the panel's button and the notes read are one judgement"
    );
    let read = updater
        .read_notes("0.10.0", false)
        .await
        .expect("the history release's own notes");
    assert!(read.markdown.starts_with("# 0.10.0"), "{}", read.markdown);

    let missing = updater
        .read_notes("0.7.0", false)
        .await
        .expect_err("a version nobody published has no notes");
    assert!(matches!(missing, crate::updater::NotesError::BadVersion));
}

#[tokio::test]
async fn the_running_build_spelled_with_a_leading_v_is_not_a_second_row() {
    // Defect G5: the running version comes from the build stamp, which carries the
    // tag's `v`, while every published document spells it bare.
    let mut mirror = Mirror::open(
        "v0.10.1",
        Some(host_platform_manifest(
            "http://127.0.0.1:1",
            "app.bin",
            "a".repeat(64),
            1,
        )),
        None,
    )
    .await;
    let channel_only = mirror.updater().versions_hub("").await;
    assert_eq!(
        listed(&channel_only),
        vec!["v0.10.1:true"],
        "the channel build the machine runs is one row: {channel_only:?}"
    );

    mirror.json(
        "/studio-versions.json",
        &index_doc(
            vec![index_row(
                &mirror.base,
                "0.10.1",
                "2026-12-05T00:00:00Z",
                None,
            )],
            Vec::new(),
        ),
    );
    let with_index = mirror.updater().versions_hub("").await;
    assert_eq!(
        listed(&with_index),
        vec!["0.10.1:true"],
        "the history row is the running build, not a second one: {with_index:?}"
    );
    assert_eq!(
        with_index.versions[0].published_at, "2026-12-05T00:00:00Z",
        "the row keeps what the publisher stated for it"
    );
}

#[tokio::test]
async fn a_pulled_running_build_is_named_even_when_the_channel_cannot_be_read() {
    let mut mirror = Mirror::open("0.10.0", None, None).await;
    mirror.json(
        "/studio-versions.json",
        &index_doc(
            Vec::new(),
            vec![withdrawn_row(
                index_row(&mirror.base, "0.10.0", "2026-11-20T00:00:00Z", None),
                "the bundle was corrupted on upload",
            )],
        ),
    );
    let hub = mirror.updater().versions_hub("").await;

    assert!(hub.err.is_some(), "the channel really was unreadable");
    let gone = hub
        .withdrawn
        .as_ref()
        .expect("a pull is news about this machine, not about the read");
    assert_eq!(gone.reason, "the bundle was corrupted on upload");
    assert!(!hub.newer);
}

#[tokio::test]
async fn a_history_release_without_notes_answers_absent_not_unreachable() {
    let mut mirror = Mirror::open(
        "0.9.0",
        Some(host_platform_manifest(
            "http://127.0.0.1:1",
            "app.bin",
            "a".repeat(64),
            1,
        )),
        None,
    )
    .await;
    mirror.json(
        "/studio-versions.json",
        &index_doc(
            vec![index_row(
                &mirror.base,
                "0.10.0",
                "2026-11-20T00:00:00Z",
                None,
            )],
            Vec::new(),
        ),
    );
    let updater = mirror.updater();

    let hub = updater.versions_hub("").await;
    assert_eq!(hub.versions.first().map(|row| row.has_notes), Some(false));
    let err = updater
        .read_notes("0.10.0", false)
        .await
        .expect_err("the row states no notes asset");
    assert!(matches!(err, crate::updater::NotesError::Absent));
}

#[test]
fn the_versions_wire_carries_the_names_the_shell_reads() {
    // The shell mirror reads camelCase, so a snake key is a field it cannot see:
    // a date, a notes button, or the reason a read failed.
    let manifest = Manifest {
        version: "0.10.1".to_owned(),
        notes: "https://example.invalid/notes.md".to_owned(),
        pub_date: "2026-12-14T00:00:00Z".to_owned(),
        platforms: Default::default(),
    };
    let hub = VersionHubBody {
        current: "0.10.0".to_owned(),
        pinned: "0.9.9".to_owned(),
        stale_pin: true,
        latest: "0.10.1".to_owned(),
        newer: true,
        versions: vec![version_entry("0.10.1", false, false, &manifest)],
        withdrawn: Some(WithdrawnBody {
            version: "0.10.1".to_owned(),
            reason: "signed by the wrong key".to_owned(),
        }),
        err: Some("update.catalog_tls_untrusted: github.com".to_owned()),
        err_code: Some("update.catalog_tls_untrusted"),
    };
    let body = serde_json::to_value(&hub).expect("encode hub");
    for key in [
        "current",
        "pinned",
        "stalePin",
        "latest",
        "newer",
        "versions",
        "withdrawn",
        "err",
        "errCode",
    ] {
        assert!(body.get(key).is_some(), "the hub lost {key}");
    }
    assert_eq!(body["pinned"], serde_json::json!("0.9.9"));
    assert_eq!(body["stalePin"], serde_json::json!(true));
    assert_eq!(
        body["errCode"],
        serde_json::json!("update.catalog_tls_untrusted")
    );
    let row = body.get("versions").and_then(|v| v.get(0)).expect("row");
    for key in [
        "version",
        "tag",
        "publishedAt",
        "hasNotes",
        "current",
        "older",
    ] {
        assert!(row.get(key).is_some(), "the version row lost {key}");
    }
    assert_eq!(
        row["publishedAt"],
        serde_json::json!("2026-12-14T00:00:00Z")
    );
    assert_eq!(row["hasNotes"], serde_json::json!(true));
    // The note the panel refuses an offer on, and the reason it prints.
    for key in ["version", "reason"] {
        assert!(
            body.get("withdrawn").and_then(|w| w.get(key)).is_some(),
            "the withdrawal note lost {key}"
        );
    }
}

// ---------------------------------------------------------------------------
// Connect-cause classification: an untrusted chain must not be reported as a
// host that was never reached, because "retry later" is the wrong advice.
// ---------------------------------------------------------------------------

fn io_caused(inner: impl std::error::Error + Send + Sync + 'static) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, inner)
}

fn untrusted_tls() -> ConnectError {
    ConnectError::Tls {
        host: "github.com".to_owned(),
        source: io_caused(rustls::Error::InvalidCertificate(
            rustls::CertificateError::UnknownIssuer,
        )),
    }
}

#[test]
fn a_rejected_certificate_reports_untrusted_rather_than_unreachable() {
    let refusal = connect_refusal(&untrusted_tls(), TransportError::CatalogUnreachable);
    assert_eq!(refusal.code(), "update.catalog_tls_untrusted");
    assert!(matches!(refusal, TransportError::CatalogTlsUntrusted(_)));
    assert!(
        untrusted_chain(&untrusted_tls())
            .expect("cause")
            .contains("github.com")
    );
}

#[test]
fn the_cause_survives_the_hops_a_client_error_adds() {
    // hyper_util boxes the connector error; an extra hop must not hide the
    // phase, which is what the old `err.to_string()` did to it.
    let boxed: Box<dyn std::error::Error + Send + Sync> = Box::new(untrusted_tls());
    let wrapped = std::io::Error::other(boxed);
    let refusal = connect_refusal(&wrapped, TransportError::CatalogUnreachable);
    assert_eq!(refusal.code(), "update.catalog_tls_untrusted");
}

#[test]
fn a_refused_socket_stays_unreachable() {
    let refused = ConnectError::Tcp {
        host: "github.com".to_owned(),
        port: 443,
        source: std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "refused"),
    };
    let refusal = connect_refusal(&refused, TransportError::CatalogUnreachable);
    assert_eq!(refusal.code(), "update.catalog_unreachable");
}

#[test]
fn a_failed_name_lookup_stays_unreachable() {
    let dns = ConnectError::Dns {
        host: "github.com".to_owned(),
        source: std::io::Error::other("no nameserver"),
    };
    assert_eq!(
        connect_refusal(&dns, TransportError::CatalogUnreachable).code(),
        "update.catalog_unreachable"
    );
    let empty = ConnectError::NoAddress {
        host: "github.com".to_owned(),
    };
    assert_eq!(
        connect_refusal(&empty, TransportError::CatalogUnreachable).code(),
        "update.catalog_unreachable"
    );
}

#[test]
fn a_tls_failure_that_is_not_about_trust_stays_unreachable() {
    // An accelerator that drops the handshake is not a certificate this system
    // refuses; claiming otherwise would point the user at their root store.
    let alert = ConnectError::Tls {
        host: "github.com".to_owned(),
        source: io_caused(rustls::Error::AlertReceived(
            rustls::AlertDescription::HandshakeFailure,
        )),
    };
    assert!(untrusted_chain(&alert).is_none());
    assert_eq!(
        connect_refusal(&alert, TransportError::CatalogUnreachable).code(),
        "update.catalog_unreachable"
    );
}

#[test]
fn a_plain_io_error_carries_no_cause_to_report() {
    let bare = std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out");
    assert!(untrusted_chain(&bare).is_none());
    assert_eq!(
        connect_refusal(&bare, TransportError::CatalogUnreachable).code(),
        "update.catalog_unreachable"
    );
}

#[tokio::test]
async fn a_handshake_that_never_completes_is_not_reported_as_untrusted() {
    // The real client path: dialling https at a plaintext listener fails inside
    // TLS, and that must stay a transport failure rather than a trust claim.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("local addr").port();
    let server = tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut scratch = [0u8; 512];
        let _ = stream.read(&mut scratch).await;
        let _ = stream.write_all(b"not tls at all").await;
    });
    let transport = Transport::new(false).expect("transport");
    let err = transport
        .get_catalog(&format!("https://127.0.0.1:{port}/latest.json"), None)
        .await
        .expect_err("a plaintext peer cannot answer the catalog");
    server.await.expect("peer task");
    assert_eq!(err.code(), "update.catalog_unreachable");
    // The phase the connector recorded has to reach the reason the UI renders;
    // the old `client error (Connect)` carried no such information at all.
    let detail = err.to_string();
    assert!(
        detail.contains("tls handshake with 127.0.0.1"),
        "the dial phase must survive into the reason: {detail}"
    );
}

#[tokio::test]
async fn the_connector_itself_records_which_phase_failed() {
    // Not a hand-built chain: the dial that production makes has to answer with
    // a typed phase, or there is no cause for the classifier to recover.
    use tower::Service as _;

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("local addr").port();
    let peer = tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut scratch = [0u8; 512];
        let _ = stream.read(&mut scratch).await;
    });

    let mut connector = crate::updater::transport::Connector::new().expect("connector");
    let refused = connector
        .call("https://127.0.0.1:1/latest.json".parse().expect("uri"))
        .await;
    let tls = connector
        .call(
            format!("https://127.0.0.1:{port}/latest.json")
                .parse()
                .expect("uri"),
        )
        .await;
    peer.await.expect("peer task");

    match refused {
        Err(ConnectError::Tcp { host, port: p, .. }) => {
            assert_eq!(host, "127.0.0.1");
            assert_eq!(p, 1);
        }
        Err(other) => panic!("a refused socket must record the tcp phase, got {other}"),
        Ok(_) => panic!("nothing listens on port 1"),
    }
    match tls {
        Err(ConnectError::Tls { host, .. }) => assert_eq!(host, "127.0.0.1"),
        Err(other) => panic!("a failed handshake must record the tls phase, got {other}"),
        Ok(_) => panic!("a plaintext peer cannot complete TLS"),
    }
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
    config.index_url = format!("{base}/studio-versions.json");
    config.allow_http_loopback = true;
    let store = FsStore::new(dir.path().to_path_buf(), "0.10.0".to_owned()).expect("store");
    let updater = Updater::new(config, store).expect("updater");

    updater
        .start_install("0.10.1", false, releases(""))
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
    config.index_url = "http://127.0.0.1:1/studio-versions.json".to_owned();
    config.allow_http_loopback = true;
    let store = FsStore::new(dir.path().to_path_buf(), "0.10.0".to_owned()).expect("store");
    let updater = Updater::new(config, store).expect("updater");

    // Both calls run on this thread before the spawned install task is polled,
    // so the first still holds the pre-spawn `starting` flag (B-04 race).
    updater
        .start_install("0.10.1", false, releases(""))
        .expect("first install starts");
    let second = updater.start_install("0.10.1", false, releases(""));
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

// ---------------------------------------------------------------------------
// Redirect policy. A release asset arrives behind a hop, so the chain has to
// be followed; the boundary is that every hop is re-checked rather than
// trusted because the first request was allowed.
// ---------------------------------------------------------------------------

/// A catalog body the parser accepts, served behind a hop.
const CATALOG: &[u8] =
    br#"{"version":"1.0.0-alpha.5","notes":"","pub_date":"2026-12-11T00:00:00Z","platforms":{}}"#;

fn catalog_at(base: &str) -> String {
    format!("{base}/latest.json")
}

#[tokio::test]
async fn a_302_to_another_path_is_followed_and_the_body_returned() {
    let mut routes = HashMap::new();
    routes.insert("/latest.json".to_owned(), moved("/catalog.json"));
    routes.insert("/catalog.json".to_owned(), served(CATALOG));
    let base = route_mirror(routes).await;
    let transport = Transport::new(true).expect("transport");
    let got = transport
        .get_catalog(&catalog_at(&base), None)
        .await
        .expect("the hop is followed");
    let CatalogResponse::Changed { body, .. } = got else {
        panic!("a catalog body is expected after the hop");
    };
    assert_eq!(parse(&body).expect("catalog").version, "1.0.0-alpha.5");
}

#[tokio::test]
async fn a_redirect_chain_past_the_bound_fails_without_reading_a_body() {
    let mut routes = HashMap::new();
    for hop in 0..6 {
        routes.insert(format!("/h{hop}"), moved(&format!("/h{}", hop + 1)));
    }
    routes.insert("/h6".to_owned(), served(b"never reached"));
    let base = route_mirror(routes).await;
    let transport = Transport::new(true).expect("transport");
    let err = transport
        .get_catalog(&format!("{base}/h0"), None)
        .await
        .expect_err("a chain longer than the bound is refused");
    assert_eq!(err.code(), "update.redirect_refused");
    assert!(err.to_string().contains("hops"), "{err}");
}

#[tokio::test]
async fn a_redirect_loop_is_refused_as_a_loop_not_as_a_bound() {
    let mut routes = HashMap::new();
    routes.insert("/loop-a".to_owned(), moved("/loop-b"));
    routes.insert("/loop-b".to_owned(), moved("/loop-a"));
    let base = route_mirror(routes).await;
    let transport = Transport::new(true).expect("transport");
    let err = transport
        .get_catalog(&format!("{base}/loop-a"), None)
        .await
        .expect_err("a chain that returns to a tried URL is refused");
    assert_eq!(err.code(), "update.redirect_refused");
    assert!(
        err.to_string().contains("already requested"),
        "{err} must name the loop"
    );
}

#[tokio::test]
async fn a_drill_redirect_off_the_mirror_is_refused() {
    let mut other_routes = HashMap::new();
    other_routes.insert("/catalog.json".to_owned(), served(CATALOG));
    let other = route_mirror(other_routes).await;
    let mut routes = HashMap::new();
    routes.insert("/latest.json".to_owned(), moved(&catalog_at(&other)));
    let base = route_mirror(routes).await;
    let transport = Transport::new(true).expect("transport");
    let err = transport
        .get_catalog(&catalog_at(&base), None)
        .await
        .expect_err("a drill mirror may only point at itself");
    assert_eq!(err.code(), "update.redirect_refused");
}

fn release_uri() -> hyper::Uri {
    "https://github.com/1012905/DeepSeek-Reasonix-rs/releases/download/studio-v1.0.0-alpha.4/app.exe"
        .parse()
        .expect("release uri")
}

#[test]
fn the_asset_hop_a_release_actually_uses_is_followed() {
    let transport = Transport::new(false).expect("transport");
    let next = transport
        .next_target(
            &release_uri(),
            Some("https://release-assets.githubusercontent.com/github-production-release-asset/1?token=x"),
            0,
        )
        .expect("the signed asset host is on the allow-list");
    assert_eq!(
        next.host(),
        Some("release-assets.githubusercontent.com"),
        "{next}"
    );
    let relative = transport
        .next_target(&release_uri(), Some("notes.md"), 0)
        .expect_err("a base-relative reference is not joined here");
    assert_eq!(relative.code(), "update.redirect_refused");
    let joined = transport
        .next_target(&release_uri(), Some("/enterprise/app.exe"), 0)
        .expect("a server-path target stays on the answered authority");
    assert_eq!(joined.host(), Some("github.com"), "{joined}");
}

#[test]
fn a_hop_off_the_allow_list_or_carrying_credentials_is_refused() {
    let transport = Transport::new(false).expect("transport");
    for location in [
        "https://evil.test/app.exe",
        "https://github.com.evil.test/app.exe",
        "//evil.test/app.exe",
        "https://user:pw@github.com/app.exe",
        "https://release-assets.githubusercontent.com:8443/app.exe",
        "ftp://github.com/app.exe",
    ] {
        let err = transport
            .next_target(&release_uri(), Some(location), 0)
            .expect_err(location);
        assert_eq!(err.code(), "update.redirect_refused", "{location}");
    }
}

#[test]
fn a_hop_that_downgrades_https_to_http_is_refused() {
    let transport = Transport::new(false).expect("transport");
    for location in [
        "http://github.com/app.exe",
        "http://release-assets.githubusercontent.com/app.exe",
    ] {
        let err = transport
            .next_target(&release_uri(), Some(location), 0)
            .expect_err(location);
        assert!(
            err.to_string().contains("not HTTPS"),
            "{err} must name the scheme"
        );
    }
}

#[test]
fn a_hop_with_no_location_or_past_the_bound_is_refused() {
    let transport = Transport::new(false).expect("transport");
    for location in [None, Some(""), Some("   ")] {
        let err = transport
            .next_target(&release_uri(), location, 0)
            .expect_err("a 3xx with no target is not a move");
        assert_eq!(err.code(), "update.redirect_refused");
    }
    let asset = "https://release-assets.githubusercontent.com/app.exe";
    assert!(
        transport
            .next_target(&release_uri(), Some(asset), 2)
            .is_ok()
    );
    let err = transport
        .next_target(&release_uri(), Some(asset), 3)
        .expect_err("the fourth hop is refused");
    assert_eq!(err.code(), "update.redirect_refused");
}

#[test]
fn a_cached_etag_does_not_cross_to_another_host() {
    assert_eq!(
        crate::updater::transport::carried_header(
            Some("\"x\""),
            Some("github.com"),
            Some("github.com")
        ),
        Some("\"x\"")
    );
    assert_eq!(
        crate::updater::transport::carried_header(
            Some("\"x\""),
            Some("github.com"),
            Some("release-assets.githubusercontent.com"),
        ),
        None
    );
}

#[test]
fn a_refusal_names_the_reason_and_never_the_signed_target() {
    let transport = Transport::new(false).expect("transport");
    let signed =
        "http://release-assets.githubusercontent.com/asset/1?sp=r&sig=SIGNEDVALUE&jwt=HEADER";
    let err = transport
        .next_target(&release_uri(), Some(signed), 0)
        .expect_err("a downgrade is refused");
    assert!(err.to_string().contains("not HTTPS"), "{err}");
    assert!(!err.to_string().contains("SIGNEDVALUE"), "{err}");
    let off_list = transport
        .next_target(
            &release_uri(),
            Some("https://evil.test/asset/1?sig=SIGNEDVALUE"),
            0,
        )
        .expect_err("an off-list host is refused");
    assert!(!off_list.to_string().contains("SIGNEDVALUE"), "{off_list}");
    assert!(
        off_list.to_string().contains("evil.test"),
        "{off_list} must still name the host"
    );
}

// ---------------------------------------------------------------------------
// Redirect policy at the branch address. The channel documents moved off the
// release asset onto `raw.githubusercontent.com`, and `release_redirect_guard()`
// is built from `ALLOWED_HOSTS`, so the hop set has to hold for that origin too.
// Every case below is a redirect *target* reached from the shipped catalog URL —
// the arm the `github.com`-origin cases above never take, because they all start
// from `release_uri()`.
// ---------------------------------------------------------------------------

/// The address this build reads the channel from, as the URI the transport dials.
fn catalog_uri() -> hyper::Uri {
    crate::updater::manifest::CATALOG_URL
        .parse()
        .expect("the shipped catalog URL parses as a URI")
}

#[test]
fn a_hop_off_the_branch_catalog_holds_to_the_release_host_policy() {
    let transport = Transport::new(false).expect("transport");
    let origin = catalog_uri();

    // The index committed beside the catalog: a server-path target takes the
    // answered authority, so this is the raw host being judged as a redirect
    // target rather than as a first request.
    let sibling = transport
        .next_target(
            &origin,
            Some("/1012905/DeepSeek-Reasonix-rs/studio-update/studio-versions.json"),
            0,
        )
        .expect("a hop to the channel document beside the catalog is followed");
    assert_eq!(
        sibling.host(),
        Some("raw.githubusercontent.com"),
        "{sibling}"
    );

    // Where the channel can legitimately send a fetch: a release's own manifest,
    // and either asset host. Plus a subdomain of the channel host, which is the
    // `.sub` arm the guard registers for every entry in `ALLOWED_HOSTS`.
    for (name, location) in [
        (
            "a release manifest the index row names",
            "https://github.com/1012905/DeepSeek-Reasonix-rs/releases/download/studio-v1.0.0/latest.json",
        ),
        (
            "the blob host",
            "https://objects.githubusercontent.com/github-production-release-asset/1",
        ),
        (
            "the signed asset host",
            "https://release-assets.githubusercontent.com/github-production-release-asset/2?token=x",
        ),
        (
            "a subdomain of the channel host",
            "https://legacy.raw.githubusercontent.com/x",
        ),
    ] {
        let next = transport
            .next_target(&origin, Some(location), 0)
            .unwrap_or_else(|err| panic!("{name}: a hop from the channel must be followed: {err}"));
        assert!(next.host().is_some(), "{name} resolved to no host");
    }

    for (name, location) in [
        ("an unrelated host", "https://evil.test/latest.json"),
        (
            "the channel host wearing another suffix",
            "https://raw.githubusercontent.com.evil.test/latest.json",
        ),
        (
            "a sibling under githubusercontent.com, which is not a registered root",
            "https://gist.githubusercontent.com/latest.json",
        ),
        (
            "a port the channel never answers on",
            "https://raw.githubusercontent.com:8443/latest.json",
        ),
        (
            "credentials in the authority",
            "https://user:pw@raw.githubusercontent.com/latest.json",
        ),
        (
            "a plain-HTTP downgrade of the channel",
            "http://raw.githubusercontent.com/latest.json",
        ),
        (
            "a reference relative to the base directory",
            "studio-versions.json",
        ),
    ] {
        let err = transport
            .next_target(&origin, Some(location), 0)
            .expect_err(name);
        assert_eq!(err.code(), "update.redirect_refused", "{name}: {err}");
    }
}

/// The drill short-circuit in `next_target` is keyed on the *answered host* being
/// loopback, not on the flag alone. Both halves matter: arming it must not let a
/// loopback mirror hand the chain to a host the production channel would reach,
/// and it must not stop a real channel host from being host-checked.
#[tokio::test]
async fn a_drill_mirror_cannot_bridge_a_hop_to_the_real_channel_host() {
    let mut routes = HashMap::new();
    routes.insert(
        "/latest.json".to_owned(),
        moved(crate::updater::manifest::CATALOG_URL),
    );
    let base = route_mirror(routes).await;
    let transport = Transport::new(true).expect("transport");
    let err = transport
        .get_catalog(&catalog_at(&base), None)
        .await
        .expect_err("a drill mirror may only ever point back at itself");
    assert_eq!(err.code(), "update.redirect_refused");
    assert!(
        err.to_string().contains("drill"),
        "{err} must name the drill confinement, not the allow-list: a hop to a host on \
         the allow-list is still a hop off the mirror"
    );
}

#[test]
fn arming_the_drill_flag_leaves_the_channel_host_under_the_host_check() {
    let transport = Transport::new(true).expect("drill-armed transport");
    let origin = catalog_uri();
    let listed = transport
        .next_target(
            &origin,
            Some("https://objects.githubusercontent.com/github-production-release-asset/1"),
            0,
        )
        .expect("the real channel host is not a loopback mirror, so the guard still follows it");
    assert_eq!(listed.host(), Some("objects.githubusercontent.com"));
    let off_list = transport
        .next_target(&origin, Some("https://evil.test/latest.json"), 0)
        .expect_err("an off-list target from the channel is refused under the drill flag too");
    assert!(
        off_list.to_string().contains("allow-list"),
        "{off_list} must come from the guard, not from the drill short-circuit"
    );
}

// ---------------------------------------------------------------------------
// The integrity posture of the production configuration. `public_key` is the
// field that would let a caller substitute a key, and `allow_http_loopback` is
// the field that opens the redirect short-circuit above; neither is pinned by a
// constant, so the posture is stated as what the built updater does.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_production_configuration_installs_only_what_the_embedded_key_signed() {
    let production = UpdaterConfig::production("0.10.0".to_owned());
    assert!(
        production.public_key.is_none(),
        "a production config that names its own key is a caller-chosen key"
    );
    assert!(
        !production.allow_http_loopback,
        "production dials https only, which is what keeps the drill redirect \
         short-circuit unreachable from a shipped build"
    );

    let asset = b"bundle bytes signed by a key this build does not carry";
    let (pub_text, pub_key, kp) = keypair();
    let signature = sign(&pub_key, &kp, asset, "app.bin");

    // One channel, published exactly: the catalog's digest claim is true, so the
    // only thing that can refuse this install is the key.
    let mut mirror = Mirror::open("0.10.0", None, None).await;
    mirror.json(
        "/latest.json",
        &host_platform_manifest(
            &mirror.base,
            "app.bin",
            digest_hex(asset),
            asset.len() as u64,
        ),
    );
    mirror.bytes("/app.bin", asset.to_vec());
    mirror.bytes("/app.bin.minisig", signature);
    assert!(
        mirror.config.public_key.is_none(),
        "the drill overrides its addresses and its scheme, never the key"
    );

    let updater = mirror.updater();
    updater
        .start_install("0.10.1", false, releases(""))
        .expect("start install");
    let progress = settled(&updater).await;
    assert_eq!(progress.phase, Phase::Error, "{progress:?}");
    assert_eq!(
        progress.code.as_deref(),
        Some("update.signature_invalid"),
        "{progress:?}"
    );
    let reason = progress.err.unwrap_or_default();
    assert!(
        reason.contains("signature"),
        "{reason} must be the embedded key refusing, not the fetch failing"
    );
    assert!(
        std::fs::read_dir(mirror.dir.path().join("current"))
            .expect("read current")
            .next()
            .is_none(),
        "an artifact the embedded key did not sign never takes the active slot"
    );
    assert!(
        std::fs::read_dir(mirror.dir.path().join("staging"))
            .expect("read staging")
            .next()
            .is_none(),
        "the refused package leaves no half install behind"
    );

    // Control: the same channel, the same bytes, one field different. Without
    // this the refusal above would also be satisfied by a broken download.
    let control = tempfile::tempdir().expect("control dir");
    let mut config = mirror.config.clone();
    config.public_key = Some(pub_text);
    let store = FsStore::new(control.path().to_path_buf(), "0.10.0".to_owned()).expect("store");
    let updater = Updater::new(config, store).expect("updater");
    updater
        .start_install("0.10.1", false, releases(""))
        .expect("start install");
    let progress = settled(&updater).await;
    assert_eq!(
        progress.phase,
        Phase::Ready,
        "the override is the only difference, so the artifact must install: {progress:?}"
    );
}
