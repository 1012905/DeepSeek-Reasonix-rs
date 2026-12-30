//! PATHS-012: legacy keyring migration, the four-state probe contract, and
//! the absence marker.
//!
//! The marker records one thing only: a probe once confirmed that env key is
//! absent. It never filters the legacy file import, an error/timeout never
//! writes it, and a backend-less platform keeps answering Unavailable so the
//! next launch retries instead of recording a false absence.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use reasonix_config::credentials::env_file_has_value;
use reasonix_config::legacy_keyring::{
    KeyringProbe, ProbeOutcome, ProbeStatus, legacy_keyring_migration_done,
    legacy_keyring_migration_marker_path, mark_legacy_keyring_migration_done,
    migrate_legacy_credentials_at_root,
};
use reasonix_config::paths::DirEnv;
use reasonix_config::roots::{RootEnv, RootId};
use tempfile::TempDir;

struct Fixture {
    _tmp: TempDir,
    /// The resolved home root (`<home>/state`, legacy files, markers).
    home: PathBuf,
    /// An otherwise empty workspace root for the project-layer lookup.
    workspace: PathBuf,
    binding: RootEnv,
}

fn fixture() -> Fixture {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    fs::create_dir_all(&base).expect("create test-tmp base");
    let tmp = tempfile::Builder::new()
        .prefix(".tmpkeyring")
        .tempdir_in(&base)
        .expect("create keyring test temp dir");
    let user_home = tmp.path().join("home");
    let config_dir = tmp.path().join("config");
    let cache_dir = tmp.path().join("cache");
    fs::create_dir_all(&user_home).unwrap();
    fs::create_dir_all(&config_dir).unwrap();
    fs::create_dir_all(&cache_dir).unwrap();

    let mut vars = BTreeMap::new();
    for (key, value) in [
        ("USERPROFILE", &user_home),
        ("HOME", &user_home),
        ("APPDATA", &config_dir),
        ("LOCALAPPDATA", &cache_dir),
        ("XDG_CONFIG_HOME", &config_dir),
        ("XDG_CACHE_HOME", &cache_dir),
    ] {
        vars.insert(key.to_owned(), value.to_string_lossy().into_owned());
    }
    let binding = RootEnv {
        env: DirEnv::with_vars(vars, user_home.clone()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    };
    let home = binding.dir(RootId::Home);
    let workspace = tmp.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    Fixture {
        _tmp: tmp,
        home,
        workspace,
        binding,
    }
}

/// Declares one provider per env key so `credentialEnvNamesForRoot` collects
/// them from the user layer.
fn write_user_providers(fixture: &Fixture, keys: &[&str]) {
    let mut body = String::new();
    for (index, key) in keys.iter().enumerate() {
        body.push_str(&format!(
            "[[providers]]\nname = \"gw-{index}\"\nkind = \"openai\"\n\
             base_url = \"https://gw-{index}.example/v1\"\nmodels = [\"m\"]\n\
             api_key_env = \"{key}\"\n"
        ));
    }
    let path = fixture.binding.user_config_path();
    fs::create_dir_all(path.parent().expect("user config parent")).unwrap();
    fs::write(path, body).unwrap();
}

fn write_workspace_provider(fixture: &Fixture, key: &str) {
    let body = format!(
        "[[providers]]\nname = \"workspace-gw\"\nkind = \"openai\"\n\
         base_url = \"https://workspace.example/v1\"\nmodels = [\"m\"]\n\
         api_key_env = \"{key}\"\n"
    );
    fs::write(fixture.workspace.join("reasonix.toml"), body).unwrap();
}

struct RecordingProbe {
    outcome: ProbeOutcome,
    calls: std::sync::Mutex<Vec<String>>,
}

impl RecordingProbe {
    fn new(status: ProbeStatus, value: &str) -> Self {
        Self {
            outcome: ProbeOutcome {
                status,
                value: value.to_owned(),
            },
            calls: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl KeyringProbe for RecordingProbe {
    fn probe(&self, key: &str) -> ProbeOutcome {
        self.calls.lock().unwrap().push(key.to_owned());
        self.outcome.clone()
    }
}

// Built where a test names it: the Windows roundtrip and the backendless probe arm.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
struct PlatformProbe;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
impl KeyringProbe for PlatformProbe {
    fn probe(&self, key: &str) -> ProbeOutcome {
        match reasonix_platform::keyring::probe(key) {
            reasonix_platform::keyring::KeyringState::Found(value) => ProbeOutcome {
                status: ProbeStatus::Found,
                value,
            },
            reasonix_platform::keyring::KeyringState::Absent => ProbeOutcome {
                status: ProbeStatus::Absent,
                value: String::new(),
            },
            reasonix_platform::keyring::KeyringState::Unavailable => ProbeOutcome {
                status: ProbeStatus::Error,
                value: String::new(),
            },
        }
    }
}

fn legacy_credentials(fixture: &Fixture) -> PathBuf {
    fixture.home.join("credentials")
}

fn marker(fixture: &Fixture, key: &str) -> PathBuf {
    legacy_keyring_migration_marker_path(&fixture.binding, key)
}

#[test]
fn the_marker_uses_raw_url_base64_and_is_per_key() {
    let fixture = fixture();
    for key in ["DEEPSEEK_API_KEY", "OPENAI_API_KEY"] {
        let path = marker(&fixture, key);
        assert!(
            path.starts_with(fixture.home.join("state/legacy-keyring-checked")),
            "{}",
            path.display()
        );
    }
    // `/` and `+` must not fold into one filename.
    let slash = marker(&fixture, "A/B+C=");
    let underscore = marker(&fixture, "A_B_C_");
    assert_ne!(slash, underscore);
    assert_eq!(slash.file_name().unwrap().to_string_lossy(), "QS9CK0M9");
}

#[test]
fn a_blank_key_or_home_has_no_marker() {
    let fixture = fixture();
    assert!(marker(&fixture, "   ").as_os_str().is_empty());
    let empty = RootEnv {
        env: DirEnv::with_vars(BTreeMap::new(), PathBuf::new()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    };
    assert!(
        legacy_keyring_migration_marker_path(&empty, "KEY")
            .as_os_str()
            .is_empty()
    );
    assert!(!legacy_keyring_migration_done(&empty, "KEY"));
    mark_legacy_keyring_migration_done(&empty, "KEY").unwrap();
}

#[test]
fn a_marker_never_skips_the_legacy_file_import() {
    let fixture = fixture();
    write_user_providers(&fixture, &["FILE_KEY", "PROBED_KEY"]);
    let path = legacy_credentials(&fixture);
    fs::write(&path, "FILE_KEY=sk-from-file\n").unwrap();
    // Both keys already carry an absence marker. The probe must not run for
    // either; the file import must still run for FILE_KEY.
    mark_legacy_keyring_migration_done(&fixture.binding, "FILE_KEY").unwrap();
    mark_legacy_keyring_migration_done(&fixture.binding, "PROBED_KEY").unwrap();

    let probe = RecordingProbe::new(ProbeStatus::Absent, "");
    migrate_legacy_credentials_at_root(&fixture.binding, &fixture.workspace, &probe).unwrap();

    assert!(env_file_has_value(
        &fixture.binding.user_credentials_path(),
        "FILE_KEY"
    ));
    assert!(
        probe.calls().is_empty(),
        "marked keys must not reach the probe: {:?}",
        probe.calls()
    );
    assert!(legacy_keyring_migration_done(&fixture.binding, "FILE_KEY"));
    assert!(legacy_keyring_migration_done(
        &fixture.binding,
        "PROBED_KEY"
    ));
}

#[test]
fn the_workspace_root_supplies_the_project_provider_keys() {
    let fixture = fixture();
    write_user_providers(&fixture, &["USER_KEY"]);
    write_workspace_provider(&fixture, "WORKSPACE_KEY");
    let probe = RecordingProbe::new(ProbeStatus::Found, "sk-workspace");
    // USER_KEY has no found value: the probe answers Found for everything, so
    // use a key-specific probe for the assertion below.
    struct OnlyWorkspace(RecordingProbe);
    impl KeyringProbe for OnlyWorkspace {
        fn probe(&self, key: &str) -> ProbeOutcome {
            if key == "WORKSPACE_KEY" {
                self.0.probe(key)
            } else {
                ProbeOutcome {
                    status: ProbeStatus::Absent,
                    value: String::new(),
                }
            }
        }
    }
    let probe = OnlyWorkspace(probe);
    migrate_legacy_credentials_at_root(&fixture.binding, &fixture.workspace, &probe).unwrap();

    assert!(
        env_file_has_value(&fixture.binding.user_credentials_path(), "WORKSPACE_KEY"),
        "the project config under the passed root must be read"
    );
    assert!(!legacy_keyring_migration_done(
        &fixture.binding,
        "WORKSPACE_KEY"
    ));
}

/// Only an OS with no backend reaches this: the scripted probes in this file
/// pin the refusal verdict on every OS.
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
#[test]
fn a_backendless_platform_answers_unavailable_and_never_marks() {
    let fixture = fixture();
    write_user_providers(&fixture, &["RELAY_KEY"]);
    assert_eq!(
        reasonix_platform::keyring::probe("RELAY_KEY"),
        reasonix_platform::keyring::KeyringState::Unavailable
    );

    migrate_legacy_credentials_at_root(&fixture.binding, &fixture.workspace, &PlatformProbe)
        .unwrap();

    assert!(!legacy_keyring_migration_done(
        &fixture.binding,
        "RELAY_KEY"
    ));
    assert!(!env_file_has_value(
        &fixture.binding.user_credentials_path(),
        "RELAY_KEY"
    ));
}

#[cfg(windows)]
#[test]
fn a_real_windows_probe_imports_found_and_marks_only_absence() {
    struct Cleanup(Vec<String>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            for account in &self.0 {
                reasonix_platform::keyring::erase_for_test(account);
            }
        }
    }

    let fixture = fixture();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let found = format!("REASONIX_TEST_FOUND_{}_{stamp}", std::process::id());
    let absent = format!("REASONIX_TEST_ABSENT_{}_{stamp}", std::process::id());
    if reasonix_platform::keyring::store_for_test(&found, "sk-real-store").is_err() {
        eprintln!("Credential Manager refused the test seed; skipping the live path");
        return;
    }
    let _cleanup = Cleanup(vec![found.clone(), absent.clone()]);

    write_user_providers(&fixture, &[&found, &absent]);
    migrate_legacy_credentials_at_root(&fixture.binding, &fixture.workspace, &PlatformProbe)
        .unwrap();

    assert!(
        env_file_has_value(&fixture.binding.user_credentials_path(), &found),
        "a real found credential is imported"
    );
    assert!(
        !legacy_keyring_migration_done(&fixture.binding, &found),
        "a found key is never marked absent"
    );
    assert!(
        legacy_keyring_migration_done(&fixture.binding, &absent),
        "only a real absent answer marks the key"
    );
    assert!(!env_file_has_value(
        &fixture.binding.user_credentials_path(),
        &absent
    ));
}
