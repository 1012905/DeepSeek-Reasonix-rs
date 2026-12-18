//! 供应商目录、保存、删除、探测与模型保存的能力矩阵

use tui_model::{ManageSupport, ModelSpec, ProviderProbeResult, ProviderSpec, caps};
use tui_protocol::{
    ManageSupportParams, ModelSaveParams, ModelSaveResult, ModelsListParams, ModelsListResult,
    ProviderProbeParams, ProviderRemoveParams, ProviderSaveParams, ProviderSaveResult,
    ProvidersListParams, ProvidersListResult, method,
};

use crate::client::Client;

fn model(id: &str) -> ModelSpec {
    ModelSpec {
        id: id.to_owned(),
        label: id.to_owned(),
        provider: None,
        description: None,
        is_default: true,
        efforts: vec!["default".to_owned(), "high".to_owned()],
        context_window: Some(128_000),
        max_output_tokens: Some(8_192),
        input: vec!["text".to_owned(), "image".to_owned()],
    }
}

fn provider() -> ProviderSpec {
    ProviderSpec {
        id: "local".to_owned(),
        label: "Local".to_owned(),
        protocol: Some("openai".to_owned()),
        base_url: Some("http://127.0.0.1:9090/v1".to_owned()),
        headers: std::collections::BTreeMap::new(),
        has_key: false,
        editable: true,
        removable: true,
        models: vec![model("local-1")],
    }
}

fn support(client: &mut Client) -> ManageSupport {
    serde_json::from_value(
        client
            .call(
                "manage-support",
                method::MANAGE_SUPPORT,
                &ManageSupportParams {},
            )
            .expect("manage.support"),
    )
    .expect("support result")
}

fn providers(client: &mut Client) -> ProvidersListResult {
    serde_json::from_value(
        client
            .call("providers", method::PROVIDERS_LIST, &ProvidersListParams {})
            .expect("providers.list"),
    )
    .expect("providers result")
}

fn models(client: &mut Client) -> ModelsListResult {
    serde_json::from_value(
        client
            .call("models", method::MODELS_LIST, &ModelsListParams {})
            .expect("models.list"),
    )
    .expect("models result")
}

#[test]
fn provider_lifecycle_round_trips_and_never_echoes_the_key() {
    let mut client = Client::spawn("full", &[]);
    let init = client.initialize();
    assert!(init.capabilities.contains(caps::PROVIDERS_LIST));
    assert!(init.capabilities.contains(caps::PROVIDERS_EDIT));
    assert!(init.capabilities.contains(caps::PROVIDERS_PROBE));
    assert!(init.capabilities.contains(caps::MODELS_EDIT));

    let support = support(&mut client);
    let provider_support = support.provider.expect("provider support");
    assert!(provider_support.create);
    assert!(provider_support.update);
    assert!(provider_support.remove);
    assert!(provider_support.probe);
    assert!(provider_support.fields.api_key);
    assert!(provider_support.models.update);
    assert!(!provider_support.protocols.is_empty());

    let listed = providers(&mut client);
    assert_eq!(listed.providers.len(), 1);
    assert_eq!(listed.providers[0].id, "mock");
    assert_eq!(listed.providers[0].models.len(), 2);

    let value = client
        .call(
            "save-new",
            method::PROVIDER_SAVE,
            &ProviderSaveParams {
                provider: provider(),
                api_key: Some("secret".to_owned()),
            },
        )
        .expect("provider.save new");
    assert!(
        value["provider"].get("api_key").is_none(),
        "key must not be echoed: {value}"
    );
    let saved: ProviderSaveResult = serde_json::from_value(value).expect("save result");
    assert!(saved.provider.has_key);
    assert_eq!(saved.provider.label, "Local");

    let listed = providers(&mut client);
    assert_eq!(listed.providers.len(), 2);
    assert!(
        models(&mut client)
            .models
            .iter()
            .any(|model| model.id == "local-1")
    );

    let mut edited = saved.provider.clone();
    edited.label = "Local Edited".to_owned();
    edited.models[0].context_window = Some(64_000);
    let saved: ProviderSaveResult = serde_json::from_value(
        client
            .call(
                "save-edit",
                method::PROVIDER_SAVE,
                &ProviderSaveParams {
                    provider: edited,
                    api_key: None,
                },
            )
            .expect("provider.save edit"),
    )
    .expect("edit result");
    assert_eq!(saved.provider.label, "Local Edited");
    assert_eq!(saved.provider.models[0].context_window, Some(64_000));
    assert!(saved.provider.has_key, "缺省密钥应保持原值");

    let probe: ProviderProbeResult = serde_json::from_value(
        client
            .call(
                "probe",
                method::PROVIDER_PROBE,
                &ProviderProbeParams {
                    provider: Some("local".to_owned()),
                    protocol: Some("openai".to_owned()),
                    base_url: "http://127.0.0.1:9090/v1".to_owned(),
                    headers: std::collections::BTreeMap::new(),
                    api_key: None,
                },
            )
            .expect("provider.probe"),
    )
    .expect("probe result");
    assert_eq!(probe.protocol.as_deref(), Some("openai"));
    assert_eq!(probe.models.len(), 2);
    assert!(probe.models[0].context_window.is_some());

    client
        .call(
            "remove",
            method::PROVIDER_REMOVE,
            &ProviderRemoveParams {
                id: "local".to_owned(),
            },
        )
        .expect("provider.remove");
    assert_eq!(providers(&mut client).providers.len(), 1);
    assert!(
        !models(&mut client)
            .models
            .iter()
            .any(|model| model.id == "local-1")
    );

    let mut edited = models(&mut client)
        .models
        .into_iter()
        .find(|model| model.id == "mock-1")
        .expect("mock-1");
    edited.label = "Mock One".to_owned();
    edited.context_window = Some(999_000);
    let saved: ModelSaveResult = serde_json::from_value(
        client
            .call(
                "save-model",
                method::MODEL_SAVE,
                &ModelSaveParams {
                    model: edited.clone(),
                },
            )
            .expect("model.save"),
    )
    .expect("model save result");
    assert_eq!(saved.model.label, "Mock One");
    let listed = models(&mut client);
    let updated = listed
        .models
        .iter()
        .find(|model| model.id == "mock-1")
        .expect("mock-1 after save");
    assert_eq!(updated.context_window, Some(999_000));
    client.shutdown();
}

#[test]
fn models_only_profile_hides_the_provider_directory() {
    let mut client = Client::spawn("full", &["--disable", "providers.list"]);
    let init = client.initialize();
    assert!(!init.capabilities.contains(caps::PROVIDERS_LIST));
    assert!(init.capabilities.contains(caps::MODELS_LIST));
    assert!(init.capabilities.contains(caps::MODELS_EDIT));

    let support = support(&mut client);
    assert!(support.provider.is_none());
    assert!(support.models.update);
    assert!(support.models.fields.context_window);

    let error = client
        .call("providers", method::PROVIDERS_LIST, &ProvidersListParams {})
        .expect_err("provider directory must be gated");
    assert!(
        error.message.contains("providers.list"),
        "unexpected error: {error:?}"
    );

    let mut edited = models(&mut client)
        .models
        .into_iter()
        .find(|model| model.id == "mock-1")
        .expect("mock-1");
    edited.label = "Only Models".to_owned();
    client
        .call(
            "save-model",
            method::MODEL_SAVE,
            &ModelSaveParams { model: edited },
        )
        .expect("model.save in models-only profile");
    client.shutdown();
}

#[test]
fn read_only_provider_profile_reports_the_missing_operations() {
    let mut client = Client::spawn(
        "full",
        &[
            "--disable",
            "providers.edit",
            "--disable",
            "providers.probe",
        ],
    );
    client.initialize();
    let support = support(&mut client);
    let provider = support.provider.expect("provider support");
    assert!(!provider.create);
    assert!(!provider.update);
    assert!(!provider.remove);
    assert!(!provider.probe);
    assert!(!provider.fields.api_key);
    assert!(!provider.models.update);

    assert_eq!(providers(&mut client).providers.len(), 1);
    let error = client
        .call(
            "save",
            method::PROVIDER_SAVE,
            &ProviderSaveParams {
                provider: provider_fixture(),
                api_key: None,
            },
        )
        .expect_err("provider.save must be gated");
    assert!(
        error.message.contains("providers.edit"),
        "unexpected error: {error:?}"
    );
    client.shutdown();
}

#[test]
fn core_profile_has_no_management_surface() {
    let mut client = Client::spawn("core", &[]);
    client.initialize();
    let error = client
        .call("support", method::MANAGE_SUPPORT, &ManageSupportParams {})
        .expect_err("core has no management surface");
    assert!(
        error.message.contains("providers.list"),
        "unexpected error: {error:?}"
    );
    client.shutdown();
}

fn provider_fixture() -> ProviderSpec {
    ProviderSpec {
        id: "read-only".to_owned(),
        label: "Read Only".to_owned(),
        protocol: Some("openai".to_owned()),
        base_url: Some("http://127.0.0.1:9091/v1".to_owned()),
        headers: std::collections::BTreeMap::new(),
        has_key: false,
        editable: false,
        removable: false,
        models: vec![model("read-only-1")],
    }
}
