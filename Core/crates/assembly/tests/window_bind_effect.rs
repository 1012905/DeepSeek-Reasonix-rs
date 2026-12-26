//! HOST-104 at the launch boundary: a runtime opened on the spec the host
//! builds from stored config carries an installed window machine, so the
//! controller — and every read that goes through it — answers the assembled
//! numbers instead of zeros (Go `build.go:530-531`,
//! `context_window_host.go:41`). The `/compaction` flip itself is pinned in
//! `reasonix-serve`'s read-model tests.

use std::sync::Arc;

use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_assembly::host::runtime_spec;
use reasonix_serve::boot::Config;
use reasonix_serve::boot::reasonix_config::provider::ProviderEntry;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_session::hub::{Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};

fn config_with_window() -> Config {
    let mut entry = ProviderEntry::default();
    entry.name = "vendor".to_owned();
    entry.kind = "openai".to_owned();
    entry.base_url = "http://127.0.0.1:1/v1".to_owned();
    entry.model = "m".to_owned();
    entry.resolved_api_key = "sk-stored".to_owned();
    entry.context_window = 128_000;
    let mut config = Config {
        default_model: "vendor/m".to_owned(),
        providers: vec![entry],
        ..Config::default()
    };
    config.agent.compact_ratio = 0.5;
    config
}

struct RealKit {
    broadcaster: Arc<Broadcaster>,
}

impl RuntimeKitFactory for RealKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: self.broadcaster.clone(),
            sink: turn_emit_pipeline(self.broadcaster.clone(), false),
            approval: None,
        }
    }
}

#[test]
fn a_launched_runtime_answers_the_assembled_window_not_zeros() {
    let root = tempfile::tempdir().expect("workspace");
    let state = tempfile::tempdir().expect("state root");
    let root = root.path().to_string_lossy().into_owned();
    let spec = runtime_spec(&config_with_window(), &root);
    assert_eq!(spec.context_window, 128_000);
    assert_eq!(spec.compact_ratio, 0.5);

    let broadcaster = Arc::new(Broadcaster::new());
    let hub = Hub::with_options(
        HubPaths {
            state_root: state.path().to_path_buf(),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit { broadcaster }),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    );
    hub.open_runtime(OpenRuntimeRequest {
        root,
        model: "vendor/m".to_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("the runtime opens");
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("the runtime published a controller");

    let window = ctrl
        .agent()
        .window()
        .expect("the launch installs the window machine");
    assert_eq!(window.compact_ratio(), 0.5);
    assert_eq!(window.effective_context_window(), 128_000);
    assert_eq!(window.compact_trigger(), 64_000);
}

/// The zeros stay reachable through the config's own silence, so the bind is
/// a carry-over of declared state and not a second default invented at the
/// hub: an undeclared entry answers the config-normalized ratio against a
/// window of none.
#[test]
fn an_undeclared_entry_still_installs_a_window_of_silence() {
    let root = tempfile::tempdir().expect("workspace");
    let state = tempfile::tempdir().expect("state root");
    let root = root.path().to_string_lossy().into_owned();
    let mut config = config_with_window();
    config.providers[0].context_window = 0;
    config.agent.compact_ratio = 0.0;
    let spec = runtime_spec(&config, &root);
    assert_eq!(
        spec.context_window, 0,
        "the silence is carried, not refilled"
    );

    let broadcaster = Arc::new(Broadcaster::new());
    let hub = Hub::with_options(
        HubPaths {
            state_root: state.path().to_path_buf(),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit { broadcaster }),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    );
    hub.open_runtime(OpenRuntimeRequest {
        root,
        model: "vendor/m".to_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("the runtime opens");
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("the runtime published a controller");
    let window = ctrl.agent().window().expect("the window is installed");
    assert_eq!(window.effective_context_window(), 0);
    assert_eq!(window.compact_trigger(), 0);
}
