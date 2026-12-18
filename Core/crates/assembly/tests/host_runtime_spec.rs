//! The desktop host's construction spec at the provider boundary: a config
//! with a source fills the fields the CLI boot fills, and a config with none
//! opens on the unconfigured placeholder instead of refusing the open.

use reasonix_assembly::host::runtime_spec;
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
