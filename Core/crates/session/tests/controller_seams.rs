//! Boot/ext-owned callback seams: the ext uihub surface provider, the
//! boot/assembly legacy migration caller, and the serve/boot legacy-listings
//! mount. The controller owns the read/install seam; the owning lane plugs
//! the concrete implementation.
//!
//! Before this seam the surface accessor returned an empty list unconditionally,
//! and the migration/listings call sites had no controller holder at all.

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use reasonix_agent::approval::Policy;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Discard;
use reasonix_contract::eventwire::extension::ExtensionSurface;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::seams::{
    ExtensionSurfaceProvider, LegacyListingsMount, LegacyMigrationRunner, RescueSummary,
};
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_tools::Registry;

fn build_controller() -> Arc<TurnController> {
    let mut cfg = ClientConfig::new("relay", "http://127.0.0.1:0", "m");
    cfg.api_key = "k".to_owned();
    let provider: Arc<dyn reasonix_provider::Provider> =
        Arc::new(build_client(&cfg).expect("build client"));
    TurnController::new(TurnControllerParts {
        config: AgentConfig {
            model_ref: "relay/m".to_owned(),
            system_prompt: "test kernel".to_owned(),
            retry_backoff: Some(Duration::ZERO),
            ..AgentConfig::default()
        },
        provider,
        registry: Arc::new(Registry::new()),
        sink: Arc::new(Discard),
        workspace_root: "C:\\work\\proj".to_owned(),
        session_dir: String::new(),
        label: "m".to_owned(),
        approval: None,
        policy: Policy::default(),
        memory: None,
    })
}

struct FakeProvider {
    inner: Vec<ExtensionSurface>,
}

impl ExtensionSurfaceProvider for FakeProvider {
    fn surfaces(&self) -> Vec<ExtensionSurface> {
        self.inner.clone()
    }
}

#[derive(Default)]
struct FakeMigration {
    calls: Mutex<u32>,
}

impl LegacyMigrationRunner for FakeMigration {
    fn migrate_legacy_sessions(&self) -> Result<usize, String> {
        *self.calls.lock().unwrap() += 1;
        Ok(3)
    }
    fn run_legacy_rescue(&self, _notice: &mut dyn FnMut(&str)) -> RescueSummary {
        RescueSummary {
            config_migrated: true,
            memory_imported: 2,
            sessions_imported: 3,
            warnings: 0,
            declined: None,
        }
    }
}

#[derive(Default)]
struct FakeMount {
    calls: Mutex<u32>,
}

impl LegacyListingsMount for FakeMount {
    fn mount_legacy_listings(&self) {
        *self.calls.lock().unwrap() += 1;
    }
}

#[test]
fn surface_accessor_is_empty_until_a_provider_is_installed() {
    let ctrl = build_controller();
    assert!(ctrl.extension_surfaces().is_empty());

    let surfaces = vec![
        ExtensionSurface {
            code: "ext-a".to_owned(),
            plugin_id: "plugin-a".to_owned(),
            surface_id: "panel".to_owned(),
            ..Default::default()
        },
        ExtensionSurface {
            code: "ext-b".to_owned(),
            plugin_id: "plugin-b".to_owned(),
            surface_id: "card".to_owned(),
            ..Default::default()
        },
    ];
    ctrl.set_extension_surfaces(Arc::new(FakeProvider {
        inner: surfaces.clone(),
    }));
    assert_eq!(ctrl.extension_surfaces(), surfaces);
}

#[test]
fn migration_runner_seam_delegates_to_the_installed_boot_caller() {
    let ctrl = build_controller();
    // No runner installed: the Go-nil answer is zero migrated, not an error.
    assert_eq!(
        ctrl.run_legacy_migration().expect("no runner is a no-op"),
        0
    );

    let runner = Arc::new(FakeMigration::default());
    ctrl.set_legacy_migration_runner(runner.clone());
    assert_eq!(ctrl.run_legacy_migration().expect("runner migrates"), 3);
    assert_eq!(*runner.calls.lock().unwrap(), 1);
}

#[test]
fn the_bare_rescue_seam_has_no_counts_until_a_producer_is_installed() {
    let ctrl = build_controller();
    assert!(
        ctrl.run_legacy_rescue(&mut |_| {}).is_none(),
        "an unbound rescue reports no halves"
    );

    let runner = Arc::new(FakeMigration::default());
    ctrl.set_legacy_migration_runner(runner.clone());
    let summary = ctrl
        .run_legacy_rescue(&mut |_| {})
        .expect("a bound producer answers");
    assert_eq!(
        (
            summary.config_migrated,
            summary.memory_imported,
            summary.sessions_imported,
            summary.warnings,
        ),
        (true, 2, 3, 0)
    );
    assert_eq!(
        summary.summary(),
        "migration rescue complete: imported config/credentials and 2 memory file(s) and 3 past session(s)"
    );
}

#[test]
fn listings_mount_seam_invokes_the_installed_serve_mount() {
    let ctrl = build_controller();
    // No mount installed: a silent no-op.
    ctrl.mount_legacy_listings();

    let mount = Arc::new(FakeMount::default());
    ctrl.set_legacy_listings_mount(mount.clone());
    ctrl.mount_legacy_listings();
    assert_eq!(*mount.calls.lock().unwrap(), 1);
}
