//! Protocol artifact generation (contract §19), row EXT-045: the generated
//! markdown index and hash artifact round-trip through `write` and `check`, and
//! `check` rejects any byte drift while naming the drifted path.

use reasonix_ext::protocolgen::{HASH_ARTIFACT_PATH, check, generate, write};
use reasonix_ext::stability::SCHEMA_HASH;

#[test]
fn freshly_generated_artifacts_pass_check_after_a_roundtrip_through_write() {
    let artifacts = generate().expect("registry valid");
    let root = tempfile::tempdir().expect("temp root");
    let root = root.path().to_str().expect("utf-8 temp root");

    write(root, &artifacts).expect("write below root");
    check(root, &artifacts).expect("freshly written artifacts match");
}

#[test]
fn check_rejects_a_drifted_artifact_and_names_the_path() {
    let artifacts = generate().expect("registry valid");
    let root = tempfile::tempdir().expect("temp root");
    let root = root.path().to_str().expect("utf-8 temp root");

    write(root, &artifacts).expect("write below root");
    check(root, &artifacts).expect("freshly written artifacts match");

    // Append one byte to the second committed copy, mirroring the Go drift case.
    let drifted = &artifacts[1];
    let committed = std::path::Path::new(root).join(&drifted.path);
    let mut bytes = std::fs::read(&committed).expect("read committed artifact");
    bytes.push(b'\n');
    std::fs::write(&committed, bytes).expect("write drifted copy");

    let err = check(root, &artifacts).expect_err("check must reject drift");
    assert_eq!(
        err.to_string(),
        format!("generated artifact drift: {}", drifted.path)
    );
}

#[test]
fn the_hash_artifact_carries_the_pinned_schema_hash() {
    let artifacts = generate().expect("registry valid");
    let hash_artifact = artifacts
        .iter()
        .find(|artifact| artifact.path == HASH_ARTIFACT_PATH)
        .expect("hash artifact present");
    let rendered = String::from_utf8_lossy(&hash_artifact.data);
    assert!(rendered.contains(SCHEMA_HASH));
}
