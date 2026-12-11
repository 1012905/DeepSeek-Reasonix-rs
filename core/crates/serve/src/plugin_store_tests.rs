//! Store tests: the package fixtures are real folders, the state is the real
//! `plugin-packages.json` document, and every assertion reads the disk back.

use super::*;
use crate::refuse::{PLUGIN_NAME_EXISTS, PLUGIN_STATE_UNREADABLE};
use crate::test_support::tempdir;
use axum::http::StatusCode;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use reasonix_config::plugin_install::load_installed_packages;

const API_V2: &str = "reasonix.io/plugin/v2";

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

fn native_package(root: &Path, name: &str, version: &str) -> PathBuf {
    let package = root.join(name);
    write(
        &package.join("reasonix-plugin.json"),
        &format!(
            "{{\"apiVersion\":\"{API_V2}\",\"name\":\"{name}\",\"version\":\"{version}\",\"description\":\"{name} tools\",\"contributes\":{{\"skills\":[\"skills\"]}}}}"
        ),
    );
    write(&package.join("skills/one/SKILL.md"), "# one\n");
    write(&package.join("skills/two/SKILL.md"), "# two\n");
    package
}

fn claude_package(root: &Path, name: &str) -> PathBuf {
    let package = root.join(name);
    write(
        &package.join(".claude-plugin/plugin.json"),
        &format!(
            "{{\"name\":\"{name}\",\"version\":\"0.3.0\",\"description\":\"{name} notes\",\"commands\":\"./commands\"}}"
        ),
    );
    write(&package.join("commands/hello.md"), "hi\n");
    package
}

fn write_state(home: &Path, plugins: serde_json::Value) {
    std::fs::create_dir_all(home).unwrap();
    let state = json!({"version": 1, "plugins": plugins});
    std::fs::write(
        home.join("plugin-packages.json"),
        serde_json::to_vec_pretty(&state).unwrap(),
    )
    .unwrap();
}

fn read_state(home: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(home.join("plugin-packages.json")).unwrap()).unwrap()
}

fn request(source: &Path) -> PluginInstallRequest {
    PluginInstallRequest {
        source: source.display().to_string(),
        ..PluginInstallRequest::default()
    }
}

#[cfg(unix)]
fn make_dir_link(target: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

#[cfg(windows)]
fn make_dir_link(target: &Path, link: &Path) -> bool {
    // `mklink` rejects a path with `..` components, which the shared test
    // tempdir path carries; settle both ends onto their real spelling first.
    let target = canonical(target).unwrap_or_else(|_| target.to_path_buf());
    let link = link
        .parent()
        .and_then(|parent| canonical(parent).ok())
        .and_then(|parent| link.file_name().map(|name| parent.join(name)))
        .unwrap_or_else(|| link.to_path_buf());
    if std::os::windows::fs::symlink_dir(&target, &link).is_ok() {
        return true;
    }
    std::process::Command::new("cmd")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(&link)
        .arg(&target)
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[test]
fn the_list_sorts_both_manifest_kinds_and_reads_their_metadata() {
    let dir = tempdir();
    let home = dir.path();
    let installed = home.join("plugins");
    let _alpha = native_package(&installed, "alpha", "2.1.0");
    let _zeta = claude_package(&installed, "zeta");
    write_state(
        home,
        json!([
            {"name": "zeta", "root": "plugins/zeta", "version": "", "description": "", "enabled": false, "status": "disabled"},
            {"name": "alpha", "root": "plugins/alpha", "version": "", "description": "", "enabled": true, "status": "active"}
        ]),
    );
    let runtime = PluginRuntime::new(home.to_path_buf(), None);
    let packages = runtime.list().unwrap();
    let names: Vec<&str> = packages
        .iter()
        .map(|package| package.name.as_str())
        .collect();
    assert_eq!(names, ["alpha", "zeta"]);
    assert_eq!(packages[0].version, "2.1.0");
    assert_eq!(packages[0].description, "alpha tools");
    assert_eq!(packages[0].manifest_kind, "native");
    assert!(packages[0].enabled);
    assert_eq!(packages[0].status, "active");
    assert_eq!(packages[1].version, "0.3.0");
    assert_eq!(packages[1].manifest_kind, "claude");
    assert!(!packages[1].enabled);
    assert_eq!(packages[1].status, "disabled");
}

#[test]
fn a_plan_names_the_target_and_writes_nothing() {
    let dir = tempdir();
    let home = dir.path();
    let source = native_package(&home.join("sources"), "alpha", "1.0.0");
    let runtime = PluginRuntime::new(home.to_path_buf(), None);
    let plan = runtime.plan(&request(&source)).unwrap();
    assert!(plan.ok);
    assert_eq!(plan.status, "planned");
    assert!(!plan.applied);
    assert_eq!(plan.actions.len(), 1);
    assert_eq!(plan.actions[0].kind, "plugin");
    assert_eq!(plan.actions[0].action, "install");
    assert_eq!(plan.actions[0].name, "alpha");
    assert_eq!(plan.actions[0].skill_count, Some(2));
    assert_eq!(plan.actions[0].skills, ["one", "two"]);
    assert_eq!(plan.plan_id.len(), 64);
    assert!(
        plan.actions[0].target.ends_with("plugins\\alpha")
            || plan.actions[0].target.ends_with("plugins/alpha")
    );
    assert!(!home.join("plugins").exists());
    assert!(!home.join("plugin-packages.json").exists());
}

#[test]
fn a_plan_blocks_an_installed_name_without_replace() {
    let dir = tempdir();
    let home = dir.path();
    let source = native_package(&home.join("sources"), "alpha", "1.0.0");
    let runtime = PluginRuntime::new(home.to_path_buf(), None);
    assert!(runtime.install(&request(&source)).unwrap().applied);
    let plan = runtime.plan(&request(&source)).unwrap();
    assert!(!plan.ok);
    assert_eq!(plan.status, "blocked");
    assert!(!plan.applied);
    assert_eq!(
        plan.error.as_deref(),
        Some("a plugin named alpha is already installed")
    );
    assert_eq!(plan.actions[0].status, "blocked");
    assert_eq!(
        plan.actions[0].error_code.as_deref(),
        Some(PLUGIN_NAME_EXISTS)
    );
    assert_eq!(read_state(home)["plugins"].as_array().unwrap().len(), 1);
}

#[test]
fn install_copies_the_tree_publishes_by_rename_and_records_one_entry() {
    let dir = tempdir();
    let home = dir.path();
    let source = native_package(&home.join("sources"), "alpha", "1.0.0");
    let runtime = PluginRuntime::new(home.to_path_buf(), None);
    let done = runtime.install(&request(&source)).unwrap();
    assert!(done.ok);
    assert!(done.applied);
    assert_eq!(done.status, "done");
    assert_eq!(done.actions[0].action, "install");
    assert_eq!(
        fs::read_to_string(home.join("plugins/alpha/skills/one/SKILL.md")).unwrap(),
        "# one\n"
    );
    let entries: Vec<String> = fs::read_dir(home.join("plugins"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(entries, ["alpha"]);
    let state = read_state(home);
    assert_eq!(state["version"], 1);
    let plugins = state["plugins"].as_array().unwrap();
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0]["name"], "alpha");
    assert_eq!(plugins[0]["root"], "plugins/alpha");
    assert_eq!(plugins[0]["enabled"], true);
    assert_eq!(plugins[0]["generation"], 1);
    let loaded = load_installed_packages(home).unwrap();
    assert_eq!(loaded.packages.len(), 1);
    assert_eq!(loaded.packages[0].skill_roots.len(), 1);
    assert_eq!(load_installed_packages(home).unwrap().warnings.len(), 0);
}

#[test]
fn a_second_install_with_replace_keeps_one_entry_and_a_new_generation() {
    let dir = tempdir();
    let home = dir.path();
    let source = native_package(&home.join("sources"), "alpha", "1.0.0");
    let runtime = PluginRuntime::new(home.to_path_buf(), None);
    assert!(runtime.install(&request(&source)).unwrap().applied);
    let update = runtime
        .install(&PluginInstallRequest {
            replace: true,
            ..request(&source)
        })
        .unwrap();
    assert!(update.applied);
    assert_eq!(update.actions[0].action, "update");
    let plugins = read_state(home)["plugins"].as_array().unwrap().clone();
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0]["generation"], 2);
    assert_eq!(plugins[0]["root"], "plugins/alpha-g2");
    assert!(home.join("plugins/alpha").is_dir());
    assert!(home.join("plugins/alpha-g2").is_dir());
    let loaded = load_installed_packages(home).unwrap();
    assert_eq!(loaded.packages.len(), 1);
    assert!(loaded.packages[0].root.ends_with("alpha-g2"));
    let again = runtime
        .install(&PluginInstallRequest {
            replace: true,
            ..request(&source)
        })
        .unwrap();
    assert!(again.applied);
    assert_eq!(
        read_state(home)["plugins"].as_array().unwrap()[0]["generation"],
        3
    );
}

#[test]
fn install_refuses_a_plan_from_a_changed_source() {
    let dir = tempdir();
    let home = dir.path();
    let source = native_package(&home.join("sources"), "alpha", "1.0.0");
    let runtime = PluginRuntime::new(home.to_path_buf(), None);
    let plan = runtime.plan(&request(&source)).unwrap();
    write(&source.join("skills/one/SKILL.md"), "# one changed\n");
    let err = runtime
        .install(&PluginInstallRequest {
            plan_id: plan.plan_id,
            ..request(&source)
        })
        .unwrap_err();
    assert!(matches!(err, PluginError::PlanMismatch { .. }), "{err:?}");
    assert!(!home.join("plugins").exists());
    assert!(!home.join("plugin-packages.json").exists());
}

#[test]
fn enabled_reports_a_reload_failure_and_still_records_the_flip() {
    let dir = tempdir();
    let home = dir.path();
    let source = native_package(&home.join("sources"), "alpha", "1.0.0");
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let runtime = PluginRuntime::new(
        home.to_path_buf(),
        Some(Arc::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
            Err("the runtime refused the reload".to_owned())
        })),
    );
    let done = runtime.install(&request(&source)).unwrap();
    assert_eq!(
        done.reload_error.as_deref(),
        Some("the runtime refused the reload")
    );
    let reload_error = runtime.set_enabled("alpha", false).unwrap();
    assert_eq!(
        reload_error.as_deref(),
        Some("the runtime refused the reload")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let plugins = read_state(home)["plugins"].as_array().unwrap().clone();
    assert_eq!(plugins[0]["enabled"], false);
    assert_eq!(plugins[0]["status"], "disabled");
    assert_eq!(
        runtime.set_enabled("nope", true).unwrap_err(),
        PluginError::NotFound {
            name: "nope".to_owned()
        }
    );
}

#[test]
fn remove_refuses_a_recorded_root_outside_the_plugin_directory() {
    let dir = tempdir();
    let home = dir.path();
    let outside = home.join("elsewhere");
    write(&outside.join("payload.txt"), "keep me\n");
    write_state(
        home,
        json!([{"name": "alpha", "root": outside.display().to_string(), "version": "1.0.0", "enabled": true}]),
    );
    let runtime = PluginRuntime::new(home.to_path_buf(), None);
    let err = runtime.remove("alpha").unwrap_err();
    assert!(matches!(err, PluginError::UnsafePath { .. }), "{err:?}");
    assert!(outside.join("payload.txt").is_file());
    assert_eq!(read_state(home)["plugins"].as_array().unwrap().len(), 1);
}

#[test]
fn remove_refuses_a_symlinked_root() {
    let dir = tempdir();
    let home = dir.path();
    let outside = home.join("outside");
    write(&outside.join("payload.txt"), "keep me\n");
    fs::create_dir_all(home.join("plugins")).unwrap();
    let link = home.join("plugins/alpha");
    if !make_dir_link(&outside, &link) {
        eprintln!("directory links are unavailable; symlinked root covered on a capable host");
        return;
    }
    write_state(
        home,
        json!([{"name": "alpha", "root": "plugins/alpha", "version": "1.0.0", "enabled": true}]),
    );
    let runtime = PluginRuntime::new(home.to_path_buf(), None);
    let err = runtime.remove("alpha").unwrap_err();
    assert!(matches!(err, PluginError::UnsafePath { .. }), "{err:?}");
    assert!(outside.join("payload.txt").is_file());
    assert_eq!(read_state(home)["plugins"].as_array().unwrap().len(), 1);
}

#[test]
fn remove_deletes_the_copy_and_the_entry() {
    let dir = tempdir();
    let home = dir.path();
    let source = native_package(&home.join("sources"), "alpha", "1.0.0");
    let runtime = PluginRuntime::new(home.to_path_buf(), None);
    assert!(runtime.install(&request(&source)).unwrap().applied);
    let plan = runtime.remove("alpha").unwrap();
    assert!(plan.ok);
    assert!(plan.applied);
    assert_eq!(plan.actions[0].action, "remove");
    assert!(!home.join("plugins/alpha").exists());
    assert_eq!(read_state(home)["plugins"].as_array().unwrap().len(), 0);
    assert!(matches!(
        runtime.remove("alpha").unwrap_err(),
        PluginError::NotFound { .. }
    ));
}

#[test]
fn a_resource_root_leaving_the_package_is_refused() {
    let dir = tempdir();
    let home = dir.path();
    let source = home.join("sources/escaping");
    write(
        &source.join("reasonix-plugin.json"),
        &format!(
            "{{\"apiVersion\":\"{API_V2}\",\"name\":\"escaping\",\"version\":\"1.0.0\",\"skills\":[\"../shared\"]}}"
        ),
    );
    write(&home.join("sources/shared/SKILL.md"), "# shared\n");
    let runtime = PluginRuntime::new(home.to_path_buf(), None);
    let err = runtime.plan(&request(&source)).unwrap_err();
    assert!(matches!(err, PluginError::UnsafePath { .. }), "{err:?}");
    assert!(!home.join("plugins").exists());
}

#[test]
fn a_symlinked_resource_root_is_refused() {
    let dir = tempdir();
    let home = dir.path();
    let source = home.join("sources/linked");
    write(
        &source.join("reasonix-plugin.json"),
        &format!(
            "{{\"apiVersion\":\"{API_V2}\",\"name\":\"linked\",\"version\":\"1.0.0\",\"skills\":[\"skills\"]}}"
        ),
    );
    let outside = home.join("outside-skills");
    write(&outside.join("one/SKILL.md"), "# outside\n");
    if !make_dir_link(&outside, &source.join("skills")) {
        eprintln!(
            "directory links are unavailable; symlinked resource root covered on a capable host"
        );
        return;
    }
    let runtime = PluginRuntime::new(home.to_path_buf(), None);
    let err = runtime.plan(&request(&source)).unwrap_err();
    assert!(matches!(err, PluginError::UnsafePath { .. }), "{err:?}");
}

#[test]
fn export_requirements_collect_the_env_and_header_keys() {
    let dir = tempdir();
    let home = dir.path();
    let source = home.join("sources/envpkg");
    write(
        &source.join("reasonix-plugin.json"),
        &format!(
            "{{\"apiVersion\":\"{API_V2}\",\"name\":\"envpkg\",\"version\":\"1.0.0\",\"contributes\":{{\"mcpServers\":{{\"lines\":{{\"command\":\"bin/lines\",\"env\":{{\"LINE_TOKEN\":\"x\"}},\"headers\":{{\"X-Tenant\":\"y\"}}}}}}}},\"runtime\":{{\"command\":\"bin/run\",\"env\":{{\"RUNTIME_TOKEN\":\"z\"}}}}}}"
        ),
    );
    let runtime = PluginRuntime::new(home.to_path_buf(), None);
    assert!(runtime.install(&request(&source)).unwrap().applied);
    assert_eq!(
        runtime.export_required_env("envpkg").unwrap(),
        ["LINE_TOKEN", "RUNTIME_TOKEN", "X-Tenant"]
    );
    assert!(matches!(
        runtime.export_required_env("nope").unwrap_err(),
        PluginError::NotFound { .. }
    ));
}

#[test]
fn a_state_version_newer_than_this_build_is_refused() {
    let dir = tempdir();
    let home = dir.path();
    std::fs::write(
        home.join("plugin-packages.json"),
        br#"{"version": 2, "plugins": []}"#,
    )
    .unwrap();
    let runtime = PluginRuntime::new(home.to_path_buf(), None);
    let err = runtime.list().unwrap_err();
    assert!(
        matches!(err, PluginError::StateUnreadable { .. }),
        "{err:?}"
    );
    assert_eq!(err.code(), PLUGIN_STATE_UNREADABLE);
}

#[test]
fn a_package_without_a_manifest_is_a_typed_manifest_error() {
    let dir = tempdir();
    let home = dir.path();
    let source = home.join("sources/empty");
    fs::create_dir_all(&source).unwrap();
    let runtime = PluginRuntime::new(home.to_path_buf(), None);
    let err = runtime.plan(&request(&source)).unwrap_err();
    assert!(
        matches!(err, PluginError::ManifestMissing { .. }),
        "{err:?}"
    );
    assert_eq!(err.status(), StatusCode::UNPROCESSABLE_ENTITY);
}
