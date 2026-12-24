//! The desktop host's construction spec at the provider boundary: a config
//! with a source fills the fields the CLI boot fills, and a config with none
//! opens on the unconfigured placeholder instead of refusing the open.

use reasonix_assembly::host::{runtime_spec, runtime_spec_for_roots};
use reasonix_serve::boot::Config;
use reasonix_serve::boot::reasonix_config::provider::ProviderEntry;
use reasonix_session::hub::ProviderPosture;

fn configured() -> Config {
    let mut entry = ProviderEntry::default();
    entry.name = "vendor".to_owned();
    entry.kind = "openai".to_owned();
    entry.base_url = "https://vendor.example/v1".to_owned();
    entry.model = "m".to_owned();
    entry.api_key_env = "VENDOR_KEY".to_owned();
    entry.resolved_api_key = "sk-stored".to_owned();

    Config {
        default_model: "vendor/m".to_owned(),
        providers: vec![entry],
        ..Config::default()
    }
}

#[test]
fn a_configured_source_fills_the_spec_the_boot_lane_fills() {
    let spec = runtime_spec(&configured(), "/tmp/ws");

    assert_eq!(spec.provider_posture, ProviderPosture::Configured);
    assert_eq!(spec.model, "m");
    assert_eq!(spec.provider_ref, "vendor/m");
    assert_eq!(spec.endpoint, "https://vendor.example/v1");
    assert_eq!(
        spec.api_key, "sk-stored",
        "the credential comes from the entry"
    );
    assert_eq!(spec.workspace_root, "/tmp/ws");
}

#[test]
fn a_config_with_no_source_opens_on_the_placeholder() {
    let mut config = Config::default();
    config.providers.clear();
    config.default_model = String::new();

    let spec = runtime_spec(&config, "/tmp/ws");

    assert_eq!(spec.provider_posture, ProviderPosture::Unconfigured);
    assert_eq!(spec.model, "none");
    assert_eq!(spec.provider_ref, "unconfigured/none");
    assert!(spec.endpoint.is_empty());
    assert!(spec.api_key.is_empty());
}

/// HOST-091: the desktop site folds the same persisted grant the CLI boot folds,
/// through the same config seam — the host's write roots come from the saved
/// record vetted at load, not from a second copy of that machine.
#[test]
fn a_saved_grant_widens_the_host_write_roots() {
    use reasonix_serve::boot::reasonix_config::RootEnv;
    use reasonix_serve::boot::reasonix_config::paths::{DirEnv, user_home_dir_in};
    use reasonix_serve::boot::reasonix_config::project_grants::ProjectGrantStore;

    let home = tempfile::tempdir().expect("home");
    let ws = tempfile::tempdir().expect("workspace");
    // The load vet holds the whole system-temp tree as a write root, so the
    // granted folder goes under the OS user's home: outside the checkout,
    // outside temp, and outside the workspace under test.
    let side = tempfile::Builder::new()
        .prefix("reasonix-extra-")
        .tempdir_in(
            user_home_dir_in(&DirEnv::process()).expect("a user home for the granted folder"),
        )
        .expect("side folder");
    let extra = side.path().join("shared");
    std::fs::create_dir(&extra).expect("granted folder");
    // The vet compares the stored spelling lexically and returns the
    // canonicalized one, so only the canonical spelling is OS-independent.
    let canonical = std::fs::canonicalize(&extra).expect("granted folder resolves");
    let granted = canonical
        .to_string_lossy()
        .strip_prefix(r"\\?\")
        .map(str::to_owned)
        .unwrap_or_else(|| canonical.to_string_lossy().into_owned());
    assert!(
        std::path::Path::new(&granted).is_absolute(),
        "the granted path is absolute on every OS: {granted}"
    );
    let root = ws.path().to_string_lossy().into_owned();
    let roots = RootEnv::for_home(&home.path().to_string_lossy());
    let config = configured();

    let before = runtime_spec_for_roots(&config, &root, "", &roots).allow_write_roots;
    assert!(
        !before.iter().any(|path| path == &granted),
        "the folder starts outside the write roots: {before:?}"
    );

    ProjectGrantStore::new(home.path())
        .update(&root, |mut grant| {
            grant.allow_write.push(granted.clone());
            grant
        })
        .expect("grant saved");

    let after = runtime_spec_for_roots(&config, &root, "", &roots).allow_write_roots;
    assert!(
        after.iter().any(|path| path == &granted),
        "the saved grant widens the host's session: {after:?}"
    );
    assert_eq!(
        after
            .iter()
            .filter(|path| *path != &granted)
            .cloned()
            .collect::<Vec<_>>(),
        before,
        "only the granted root is added"
    );
}
