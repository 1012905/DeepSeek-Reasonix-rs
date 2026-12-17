//! 管理面命令：能力门、请求形状与应答转发

use std::collections::BTreeMap;

use tui_model::{
    AdapterCommand, AdapterError, AdapterReply, AdapterReplyEnvelope, AdapterRequest,
    CapabilitySet, ErrorCode, ManageSupport, ModelSpec, ProviderProbeResult, ProviderSpec, caps,
};
use tui_shell::{Shell, ShellChange, ShellError};

use crate::support::{adapter, caps};

fn manage_caps() -> CapabilitySet {
    caps()
        .with(caps::MODELS_LIST)
        .with(caps::MODELS_EDIT)
        .with(caps::PROVIDERS_LIST)
        .with(caps::PROVIDERS_EDIT)
        .with(caps::PROVIDERS_PROBE)
}

fn model() -> ModelSpec {
    ModelSpec {
        id: "m-1".to_owned(),
        label: "M1".to_owned(),
        provider: Some("local".to_owned()),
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
        base_url: Some("http://127.0.0.1:8080/v1".to_owned()),
        headers: BTreeMap::from([("X-Team".to_owned(), "platform".to_owned())]),
        has_key: true,
        editable: true,
        removable: true,
        models: vec![model()],
    }
}

fn forwarded(shell: &mut Shell, request: AdapterRequest, reply: AdapterReply) -> ShellChange {
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply,
    });
    assert!(change.last_error.is_none(), "管理面失败应交给 UI 就地显示");
    change
}

#[test]
fn management_commands_are_capability_gated() {
    let mut shell = Shell::new(adapter(), CapabilitySet::new());
    for result in [
        shell.manage_support(),
        shell.list_providers(),
        shell.save_provider(provider(), None),
        shell.remove_provider("local".to_owned()),
        shell.probe_provider(
            None,
            None,
            "http://127.0.0.1:8080/v1".to_owned(),
            BTreeMap::new(),
            None,
        ),
        shell.save_model(model()),
    ] {
        assert!(
            matches!(result, Err(ShellError::CapabilityUnavailable(_))),
            "{result:?}"
        );
    }

    // 只有模型编辑时仍能问支持矩阵；供应商入口不进
    let mut models_only = Shell::new(
        adapter(),
        caps().with(caps::MODELS_LIST).with(caps::MODELS_EDIT),
    );
    assert!(models_only.manage_support().is_ok());
    assert!(matches!(
        models_only.list_providers(),
        Err(ShellError::CapabilityUnavailable(_))
    ));
}

#[test]
fn management_commands_carry_the_draft_shape() {
    let mut shell = Shell::new(adapter(), manage_caps());

    let support = shell.manage_support().expect("support");
    assert!(matches!(support.command, AdapterCommand::ManageSupport));

    let list = shell.list_providers().expect("providers");
    assert!(matches!(list.command, AdapterCommand::ListProviders));

    let save = shell
        .save_provider(provider(), Some("secret".to_owned()))
        .expect("save");
    match save.command {
        AdapterCommand::SaveProvider {
            provider: saved,
            api_key,
        } => {
            assert_eq!(saved.id, "local");
            assert_eq!(saved.models[0].context_window, Some(128_000));
            assert_eq!(api_key.as_deref(), Some("secret"));
        }
        other => panic!("unexpected command: {other:?}"),
    }

    let remove = shell.remove_provider("local".to_owned()).expect("remove");
    assert!(matches!(
        remove.command,
        AdapterCommand::RemoveProvider { ref id } if id == "local"
    ));

    let probe = shell
        .probe_provider(
            Some("local".to_owned()),
            Some("openai".to_owned()),
            "http://127.0.0.1:8080/v1".to_owned(),
            BTreeMap::new(),
            None,
        )
        .expect("probe");
    match probe.command {
        AdapterCommand::ProbeProvider {
            provider,
            protocol,
            base_url,
            ..
        } => {
            assert_eq!(provider.as_deref(), Some("local"));
            assert_eq!(protocol.as_deref(), Some("openai"));
            assert_eq!(base_url, "http://127.0.0.1:8080/v1");
        }
        other => panic!("unexpected command: {other:?}"),
    }

    let model = shell.save_model(model()).expect("model");
    assert!(matches!(model.command, AdapterCommand::SaveModel { .. }));
}

#[test]
fn management_replies_reach_the_caller_verbatim() {
    let mut shell = Shell::new(adapter(), manage_caps());

    let request = shell.manage_support().expect("support");
    let support = ManageSupport::default();
    let change = forwarded(
        &mut shell,
        request,
        AdapterReply::ManageSupport(support.clone()),
    );
    assert_eq!(change.manage, Some(AdapterReply::ManageSupport(support)));

    let request = shell.list_providers().expect("providers");
    let providers = vec![provider()];
    let change = forwarded(
        &mut shell,
        request,
        AdapterReply::ProviderList(providers.clone()),
    );
    assert_eq!(change.manage, Some(AdapterReply::ProviderList(providers)));

    let request = shell
        .save_provider(provider(), Some("secret".to_owned()))
        .expect("save");
    let saved = provider();
    let change = forwarded(
        &mut shell,
        request,
        AdapterReply::ProviderSaved(saved.clone()),
    );
    assert_eq!(change.manage, Some(AdapterReply::ProviderSaved(saved)));

    let request = shell.remove_provider("local".to_owned()).expect("remove");
    let change = forwarded(&mut shell, request, AdapterReply::ProviderRemoved);
    assert_eq!(change.manage, Some(AdapterReply::ProviderRemoved));

    let request = shell
        .probe_provider(
            None,
            None,
            "http://127.0.0.1:8080/v1".to_owned(),
            BTreeMap::new(),
            None,
        )
        .expect("probe");
    let probe = ProviderProbeResult {
        protocol: Some("openai".to_owned()),
        models: vec![model()],
        ..ProviderProbeResult::default()
    };
    let change = forwarded(
        &mut shell,
        request,
        AdapterReply::ProviderProbe(probe.clone()),
    );
    assert_eq!(change.manage, Some(AdapterReply::ProviderProbe(probe)));

    let request = shell.save_model(model()).expect("model");
    let saved = model();
    let change = forwarded(&mut shell, request, AdapterReply::ModelSaved(saved.clone()));
    assert_eq!(change.manage, Some(AdapterReply::ModelSaved(saved)));
}

#[test]
fn management_failures_are_forwarded_without_a_shell_toast() {
    let mut shell = Shell::new(adapter(), manage_caps());
    let error = AdapterError {
        code: ErrorCode::Protocol,
        message: "provider denied".to_owned(),
        retryable: false,
        session: None,
        turn: None,
    };
    let request = shell.list_providers().expect("providers");
    let change = forwarded(&mut shell, request, AdapterReply::Failed(error.clone()));
    assert_eq!(change.manage, Some(AdapterReply::Failed(error)));

    let request = shell.list_providers().expect("providers");
    let change = forwarded(
        &mut shell,
        request,
        AdapterReply::TimedOut("providers.list".to_owned()),
    );
    assert_eq!(
        change.manage,
        Some(AdapterReply::TimedOut("providers.list".to_owned()))
    );
}
