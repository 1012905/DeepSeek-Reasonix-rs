//! 供应商管理屏：双栏、窄屏、字段隐藏与 /provide 入口

use tui_model::{
    ManageSupport, ModelFields, ModelSpec, ModelSupport, ProtocolChoice, ProviderFields,
    ProviderProbeResult, ProviderSpec, ProviderSupport,
};

use crate::support::*;

fn model_support() -> ModelSupport {
    ModelSupport {
        create: true,
        update: true,
        remove: true,
        fetch: true,
        fields: ModelFields {
            label: true,
            context_window: true,
            max_output_tokens: true,
            input: true,
            efforts: true,
        },
    }
}

fn provider_support() -> ProviderSupport {
    ProviderSupport {
        create: true,
        update: true,
        remove: true,
        probe: true,
        fields: ProviderFields {
            label: true,
            protocol: true,
            base_url: true,
            headers: true,
            api_key: true,
        },
        models: model_support(),
        protocols: vec![ProtocolChoice {
            id: "openai".to_owned(),
            label: "OpenAI Chat Completions".to_owned(),
        }],
    }
}

fn provider() -> ProviderSpec {
    ProviderSpec {
        id: "mock".to_owned(),
        label: "Mock Provider".to_owned(),
        protocol: Some("openai".to_owned()),
        base_url: Some("http://127.0.0.1:8080/v1".to_owned()),
        headers: BTreeMap::from([("X-Mock".to_owned(), "1".to_owned())]),
        has_key: true,
        editable: true,
        removable: true,
        models: models(),
    }
}

fn manage_caps() -> tui_model::CapabilitySet {
    model_caps()
        .with(caps::MODELS_EDIT)
        .with(caps::PROVIDERS_LIST)
        .with(caps::PROVIDERS_EDIT)
        .with(caps::PROVIDERS_PROBE)
}

fn open_manage(capabilities: tui_model::CapabilitySet) -> (tui_shell::Shell, tui_ui::Ui) {
    let shell = shell(capabilities);
    let mut ui = Ui::new();
    ui.show(Screen::Providers);
    (shell, ui)
}

#[test]
fn the_provider_screen_shows_the_list_and_form() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    let frame = render(&mut ui, &shell, 120, 30, 0);
    let text = frame.snapshot().text();
    for expected in [
        "供应商管理",
        "Mock Provider",
        "供应商 ID",
        "Base URL",
        "http://127.0.0.1:8080/v1",
        "模型",
        "mock-1",
        "API Key",
    ] {
        assert!(text.contains(expected), "missing `{expected}`:\n{text}");
    }
    assert!(!text.contains("secret"), "key must never be echoed: {text}");
}

#[test]
fn arrows_move_the_left_column_and_the_right_column() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider(), second_provider()]);
    render(&mut ui, &shell, 120, 30, 0);

    // 列表焦点：←→ 归左栏，换供应商
    press(&mut ui, &shell, key(KeyCode::Right));
    let text = render(&mut ui, &shell, 120, 30, 1).snapshot().text();
    assert!(text.contains("ID kimi · 0 个模型"), "→ 换到下一条: {text}");

    // 列表焦点：↓ 归右栏，把握键盘带进卡片并往下走一行
    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        ui.route_info(&shell.state).editing,
        "↓ 进卡片后回车应直接进字段编辑"
    );
    press(&mut ui, &shell, Effect::Action(Action::Escape));

    // 右栏焦点：← 回左栏，并把左栏选中挪回上一条
    press(&mut ui, &shell, key(KeyCode::Left));
    let text = render(&mut ui, &shell, 120, 30, 3).snapshot().text();
    assert!(text.contains("ID mock · 2 个模型"), "← 换回上一条: {text}");
    assert!(
        text.lines().any(|line| line.contains("▌ Mock Provider")),
        "列表重新拿到焦点: {text}"
    );
    // 键盘确实回到列表：回车打开供应商，而不是进字段编辑
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(!ui.route_info(&shell.state).editing, "← 应把握键盘带回列表");
}

#[test]
fn at_the_last_provider_right_still_returns_to_the_list() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider(), second_provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, key(KeyCode::Right)); // 选中第二条
    press(&mut ui, &shell, key(KeyCode::Down)); // 进卡片，落到显示名称
    press(&mut ui, &shell, key(KeyCode::Right)); // 已在最后一条，焦点照样回列表
    let text = render(&mut ui, &shell, 120, 30, 1).snapshot().text();
    assert!(text.contains("ID kimi"), "选中项不该再走: {text}");
    // 焦点确实回到列表：回车打开供应商，而不是进字段编辑
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(!ui.route_info(&shell.state).editing, "焦点要回列表");
    assert!(
        text.lines().any(|line| line.contains("▌ Kimi")),
        "列表重新拿到焦点: {text}"
    );
}

#[test]
fn down_and_up_cross_between_the_card_body_and_the_action_bar() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    open_card(&shell, &mut ui);
    // 一路 ↓：正文末行之后落进动作栏，停在保存上
    for _ in 0..40 {
        press(&mut ui, &shell, key(KeyCode::Down));
    }
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, UiAction::SaveProvider { .. })),
        "↓ 要跨进动作栏: {actions:?}"
    );
}

#[test]
fn up_from_the_first_action_row_returns_to_the_card_body() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    open_card(&shell, &mut ui);
    for _ in 0..40 {
        press(&mut ui, &shell, key(KeyCode::Down));
    }
    // 保存 → 正文末条（拉取模型）；Enter 转而发探测
    press(&mut ui, &shell, key(KeyCode::Up));
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, UiAction::ProbeProvider { .. })),
        "↑ 要跨回正文: {actions:?}"
    );
}

#[test]
fn a_narrow_list_enters_the_detail_with_right_and_leaves_with_left() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider(), second_provider()]);
    render(&mut ui, &shell, 70, 24, 0);
    press(&mut ui, &shell, key(KeyCode::Right));
    let text = render(&mut ui, &shell, 70, 24, 1).snapshot().text();
    assert!(text.contains("Base URL"), "→ 进详情: {text}");

    press(&mut ui, &shell, key(KeyCode::Left));
    let text = render(&mut ui, &shell, 70, 24, 2).snapshot().text();
    assert!(!text.contains("Base URL"), "← 回列表: {text}");
    assert!(text.contains("Kimi"), "{text}");
}

#[test]
fn unsupported_fields_are_hidden() {
    let (shell, mut ui) = open_manage(manage_caps());
    let mut support = provider_support();
    support.fields.api_key = false;
    support.fields.headers = false;
    ui.manage_support_loaded(ManageSupport {
        provider: Some(support),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    let frame = render(&mut ui, &shell, 120, 30, 0);
    let text = frame.snapshot().text();
    assert!(!text.contains("API Key"), "{text}");
    assert!(!text.contains("额外请求头"), "{text}");
    assert!(text.contains("Base URL"), "{text}");
}

#[test]
fn a_hidden_headers_field_saves_the_original_value() {
    let (shell, mut ui) = open_manage(manage_caps());
    let mut support = provider_support();
    support.fields.headers = false;
    ui.manage_support_loaded(ManageSupport {
        provider: Some(support),
        models: model_support(),
    });
    let mut original = provider();
    // 带分号的值不能走输入框往返，隐藏后也不该拦住保存
    original.headers =
        BTreeMap::from([("Accept".to_owned(), "text/event-stream; q=0.9".to_owned())]);
    ui.providers_loaded(vec![original.clone()]);
    render(&mut ui, &shell, 120, 30, 0);
    let actions = press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Char('s'),
            modifiers: Modifiers::ctrl(),
        }),
    );
    let saved = actions
        .iter()
        .find_map(|action| match action {
            UiAction::SaveProvider { provider, .. } => Some(provider),
            _ => None,
        })
        .expect("Ctrl+S 要发出保存");
    assert_eq!(saved.headers, original.headers);
}

#[test]
fn a_narrow_screen_starts_with_the_list_and_enters_the_form() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    let frame = render(&mut ui, &shell, 70, 24, 0);
    let text = frame.snapshot().text();
    assert!(text.contains("Mock Provider"), "{text}");
    assert!(!text.contains("Base URL"), "窄屏先只看列表:\n{text}");

    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(actions.is_empty(), "{actions:?}");
    let frame = render(&mut ui, &shell, 70, 24, 0);
    let text = frame.snapshot().text();
    assert!(text.contains("Base URL"), "Enter 进入详情:\n{text}");
    assert!(text.contains("Mock Provider"), "{text}");
}

#[test]
fn models_only_mode_drops_the_provider_form() {
    let mut shell = shell(model_caps().with(caps::MODELS_EDIT));
    shell.state.models = models();
    shell.state.models_loaded = true;
    let mut ui = Ui::new();
    ui.show(Screen::Providers);
    ui.manage_support_loaded(ManageSupport {
        provider: None,
        models: ModelSupport {
            create: true,
            update: true,
            remove: false,
            fetch: false,
            fields: ModelFields {
                label: true,
                context_window: true,
                max_output_tokens: true,
                input: true,
                efforts: true,
            },
        },
    });
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let text = frame.snapshot().text();
    assert!(text.contains("模型管理"), "{text}");
    assert!(text.contains("mock-1"), "{text}");
    assert!(!text.contains("Base URL"), "{text}");
}

#[test]
fn the_api_key_editor_masks_what_is_typed() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    // ID、显示名、协议、地址、请求头、密钥
    for _ in 0..5 {
        press(
            &mut ui,
            &shell,
            Effect::Key(KeyEvent {
                code: KeyCode::Down,
                modifiers: Modifiers::NONE,
            }),
        );
    }
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    for ch in "secret".chars() {
        press(
            &mut ui,
            &shell,
            Effect::Key(KeyEvent {
                code: KeyCode::Char(ch),
                modifiers: Modifiers::NONE,
            }),
        );
    }
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(text.contains("******"), "密钥要按字节掩码:\n{text}");
    assert!(!text.contains("secret"), "明文密钥不能上屏:\n{text}");
}

#[test]
fn a_model_row_opens_the_model_editor() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    for _ in 0..6 {
        press(
            &mut ui,
            &shell,
            Effect::Key(KeyEvent {
                code: KeyCode::Down,
                modifiers: Modifiers::NONE,
            }),
        );
    }
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(text.contains("模型 ID"), "{text}");
    assert!(text.contains("上下文窗口"), "{text}");
    assert!(text.contains("推理等级"), "{text}");
}

#[test]
fn probe_candidates_can_be_added_to_the_draft() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let actions = press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Char('r'),
            modifiers: Modifiers::NONE,
        }),
    );
    assert!(
        actions.iter().any(|action| matches!(
            action,
            UiAction::ProbeProvider {
                provider: Some(id),
                ..
            } if id == "mock"
        )),
        "拉取模型应带上已保存的供应商 id: {actions:?}"
    );
    ui.provider_probed(ProviderProbeResult {
        protocol: Some("openai".to_owned()),
        protocols: vec!["openai".to_owned()],
        base_url: None,
        models: vec![ModelSpec {
            id: "probe-1".to_owned(),
            label: "Probe 1".to_owned(),
            provider: Some("mock".to_owned()),
            description: None,
            is_default: false,
            efforts: vec!["default".to_owned()],
            context_window: Some(64_000),
            max_output_tokens: None,
            input: vec!["text".to_owned()],
        }],
        warnings: vec![],
    });
    // 候选一行，下面是「加入选中模型」
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        }),
    );
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(text.contains("Probe 1"), "候选没进草稿:\n{text}");
    assert!(text.contains("未保存"), "加入候选后应置脏:\n{text}");
}

#[test]
fn models_only_editor_saves_a_global_model() {
    let mut shell = shell(model_caps().with(caps::MODELS_EDIT));
    shell.state.models = models();
    shell.state.models_loaded = true;
    let mut ui = Ui::new();
    ui.show(Screen::Providers);
    ui.manage_support_loaded(ManageSupport {
        provider: None,
        models: ModelSupport {
            remove: false,
            fetch: false,
            ..model_support()
        },
    });
    render(&mut ui, &shell, 100, 30, 0);
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    // 模型编辑器从 ID 起算，PgDn 一次落到「完成」
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::PageDown,
            modifiers: Modifiers::NONE,
        }),
    );
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, UiAction::SaveModel { .. })),
        "{actions:?}"
    );
    ui.model_saved(models()[0].clone());
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("已保存"), "{text}");
}

#[test]
fn a_save_reports_in_a_toast_and_keeps_the_footer_hints() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    ui.provider_saved(provider());
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(text.contains("✓ 已保存"), "完成回执应走右上角气泡:\n{text}");
    assert!(
        text.contains("Tab 焦点"),
        "底栏应恢复键位提示，不再被回执占住:\n{text}"
    );
    assert!(
        text.contains("Ctrl+S 保存"),
        "底栏要给出保存快捷键:\n{text}"
    );
}

#[test]
fn ctrl_s_saves_the_provider_without_moving_focus() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    let actions = press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Char('s'),
            modifiers: Modifiers::ctrl(),
        }),
    );
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, UiAction::SaveProvider { .. })),
        "Ctrl+S 要直接发保存: {actions:?}"
    );
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(
        text.lines().any(|line| line.contains("▌ Mock Provider")),
        "{text}"
    );
}

#[test]
fn a_failed_save_releases_the_form_and_reports_in_the_footer() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    // Enter 已把焦点交给卡片，Tab 一次就停在动作栏的保存上
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Tab,
            modifiers: Modifiers::NONE,
        }),
    );
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, UiAction::SaveProvider { .. })),
        "{actions:?}"
    );
    // shell 侧拒绝：错误进底栏，等待解除，再按保存还能再发一次
    ui.manage_failed("boom");
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(text.contains("boom"), "{text}");
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, UiAction::SaveProvider { .. })),
        "失败后仍卡在等待: {actions:?}"
    );
}

#[test]
fn the_provide_command_opens_the_screen_and_asks_for_support() {
    let shell = shell(manage_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 40, 0);
    ui.dispatch(&shell.state, &[paste("/provide")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, UiAction::LoadManageSupport)),
        "{actions:?}"
    );
    assert_eq!(ui.route_info(&shell.state).screen, "providers");
}

#[test]
fn provide_also_opens_from_a_chat_column() {
    let mut shell = shell(manage_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 40, 0);
    ui.dispatch(&shell.state, &[paste("/provide")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, UiAction::LoadManageSupport)),
        "{actions:?}"
    );
    assert_eq!(ui.route_info(&shell.state).screen, "providers");
}

fn key(code: KeyCode) -> Effect {
    Effect::Key(KeyEvent {
        code,
        modifiers: Modifiers::NONE,
    })
}

fn open_card(shell: &tui_shell::Shell, ui: &mut tui_ui::Ui) {
    press(ui, shell, Effect::Action(Action::SendPrompt));
}

/// 卡片字段行的命中：按标签文字找同一行的那条 form 命中
fn form_hit(frame: &Frame, label: &str) -> String {
    let y = line_y(frame, label);
    frame
        .hits()
        .iter()
        .find(|hit| hit.rect.y == y && hit.id.starts_with("providers:form:"))
        .map(|hit| hit.id.clone())
        .unwrap_or_else(|| panic!("no form row for `{label}`"))
}

/// 字段行值区（输入框本身）的命中
fn value_hit(frame: &Frame, label: &str) -> String {
    let y = line_y(frame, label);
    frame
        .hits()
        .iter()
        .find(|hit| hit.rect.y == y && hit.id.ends_with(":value"))
        .map(|hit| hit.id.clone())
        .unwrap_or_else(|| panic!("no value hit for `{label}`"))
}

fn line_y(frame: &Frame, label: &str) -> u16 {
    let text = frame.snapshot().text();
    text.lines()
        .position(|line| line.contains(label))
        .unwrap_or_else(|| panic!("missing `{label}`:\n{text}")) as u16
}

fn row_x(frame: &Frame, id: &str) -> u16 {
    frame
        .hits()
        .iter()
        .find(|hit| hit.id == id)
        .map(|hit| hit.rect.x)
        .unwrap_or_else(|| panic!("missing hit {id}"))
}

fn row_y(frame: &Frame, id: &str) -> u16 {
    frame
        .hits()
        .iter()
        .find(|hit| hit.id == id)
        .map(|hit| hit.rect.y)
        .unwrap_or_else(|| panic!("missing hit {id}"))
}

fn provider_with_models(models: Vec<ModelSpec>) -> ProviderSpec {
    let mut provider = provider();
    provider.models = models;
    provider
}

fn model(id: &str, label: &str, context: Option<u64>, output: Option<u64>) -> ModelSpec {
    ModelSpec {
        id: id.to_owned(),
        label: label.to_owned(),
        provider: Some("mock".to_owned()),
        description: None,
        is_default: false,
        efforts: vec!["default".to_owned()],
        context_window: context,
        max_output_tokens: output,
        input: vec!["text".to_owned()],
    }
}

#[test]
fn the_card_reads_as_sections_with_one_primary_action() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider(), second_provider()]);
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    for expected in [
        "供应商",
        "Mock Provider",
        "Kimi",
        "连接",
        "密钥已存",
        "模型 2",
        "上下文",
        "输出",
        "图像",
        "＋ 添加模型",
        "↻ 拉取模型",
        "保存",
        "d 删除供应商",
    ] {
        assert!(text.contains(expected), "missing `{expected}`:\n{text}");
    }
    assert!(!text.contains("未保存"), "干净的草稿不该写脏标:\n{text}");
}

#[test]
fn a_model_row_needs_a_double_click_to_open_its_editor() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    open_card(&shell, &mut ui);
    let frame = render(&mut ui, &shell, 120, 30, 1);
    let id = form_hit(&frame, "Mock 1");

    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: id.clone(),
            action: None,
            count: 1,
        }],
    );
    let text = render(&mut ui, &shell, 120, 30, 2).snapshot().text();
    assert!(
        !text.contains("模型 ID"),
        "单击只选中，不打开编辑器:\n{text}"
    );

    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id,
            action: None,
            count: 2,
        }],
    );
    let text = render(&mut ui, &shell, 120, 30, 3).snapshot().text();
    assert!(text.contains("模型 ID"), "双击才进模型编辑器:\n{text}");
}

#[test]
fn the_model_table_uses_short_units_and_reports_overflow() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    let models = (0..16)
        .map(|index| {
            model(
                &format!("mock-{index}"),
                &format!("Mock {index}"),
                Some(128_000),
                Some(8_192),
            )
        })
        .collect();
    ui.providers_loaded(vec![provider_with_models(models)]);
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(text.contains("128k"), "上下文要用短单位:\n{text}");
    assert!(text.contains("8k"), "输出要用短单位:\n{text}");
    assert!(text.contains("还有"), "放不下的模型要报数:\n{text}");
    assert!(text.contains("模型 16"), "{text}");
}

#[test]
fn the_narrow_detail_fills_the_screen_and_shortens_the_footer() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider(), second_provider()]);
    render(&mut ui, &shell, 70, 24, 0);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(actions.is_empty(), "{actions:?}");
    let text = render(&mut ui, &shell, 70, 24, 0).snapshot().text();
    assert!(text.contains("‹"), "详情页要有返回入口:\n{text}");
    assert!(text.contains("连接"), "{text}");
    press(&mut ui, &shell, Effect::Action(Action::Escape));
    let text = render(&mut ui, &shell, 70, 24, 0).snapshot().text();
    assert!(text.contains("Kimi"), "Esc 回列表:\n{text}");
}

#[test]
fn hovering_a_row_does_not_move_the_selection() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider(), second_provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    press(
        &mut ui,
        &shell,
        Effect::Hover(Some("providers:row:1".to_owned())),
    );
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(
        text.contains("ID mock · 2 个模型"),
        "选中仍在第一条:\n{text}"
    );
    let frame = render(&mut ui, &shell, 120, 30, 0);
    let row = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "providers:row:1")
        .expect("hovered row");
    let title = frame
        .snapshot()
        .style_at(row.rect.x + 2, row.rect.y)
        .expect("hovered title");
    assert_eq!(title.fg, ui.theme().body().fg, "悬停标题要提亮");
    assert!(!title.bold, "悬停不加粗");
}

#[test]
fn clicking_a_provider_keeps_the_list_focus_color() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider(), second_provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: "providers:row:1".to_owned(),
            action: None,
            count: 1,
        }],
    );
    let frame = render(&mut ui, &shell, 120, 30, 1);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    assert!(text.contains("ID kimi · 0 个模型"), "{text}");
    // 卡片没接焦点：字段行不铺选中底色
    let form = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "providers:form:0")
        .expect("卡片字段行");
    assert_ne!(
        snapshot
            .style_at(form.rect.x, form.rect.y)
            .and_then(|style| style.bg),
        Some(ui.theme().accent_soft),
        "单击不抢卡片焦点: {text}"
    );
    let y = text
        .lines()
        .position(|line| line.contains("▌ Kimi"))
        .expect("Kimi 选中行") as u16;
    let marker = snapshot.style_at(2, y).expect("竖条格");
    assert_eq!(
        marker.fg,
        Some(ui.theme().accent),
        "鼠标选中的竖条也要用焦点色"
    );

    open_card(&shell, &mut ui);
    let frame = render(&mut ui, &shell, 120, 30, 2);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    let y = text
        .lines()
        .position(|line| line.contains("▌ Kimi"))
        .expect("Kimi 选中行") as u16;
    let marker = snapshot.style_at(2, y).expect("竖条格");
    assert_eq!(
        marker.fg,
        Some(ui.theme().accent),
        "焦点进卡片后选中竖条仍要亮着"
    );
}

#[test]
fn clicking_a_field_row_starts_editing() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    let frame = render(&mut ui, &shell, 120, 30, 0);
    let id = form_hit(&frame, "Base URL");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id,
            action: None,
            count: 1,
        }],
    );
    assert!(
        ui.route_info(&shell.state).editing,
        "单击字段行就该直接进编辑"
    );
    press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert!(!ui.route_info(&shell.state).editing, "Esc 退出编辑");
}

#[test]
fn leaving_a_field_settles_the_value() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    let frame = render(&mut ui, &shell, 120, 30, 0);
    let base = form_hit(&frame, "Base URL");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: base,
            action: None,
            count: 1,
        }],
    );
    press(&mut ui, &shell, key(KeyCode::Char('x')));
    let frame = render(&mut ui, &shell, 120, 30, 1);
    let label = form_hit(&frame, "显示名称");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: label,
            action: None,
            count: 1,
        }],
    );
    let text = render(&mut ui, &shell, 120, 30, 2).snapshot().text();
    assert!(
        text.contains("http://127.0.0.1:8080/v1x"),
        "离开字段要先落值:\n{text}"
    );
    assert!(ui.route_info(&shell.state).editing, "编辑器要跟着选中行走");
}

#[test]
fn clicking_the_label_of_an_editing_field_settles_it() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    let frame = render(&mut ui, &shell, 120, 30, 0);
    let row = form_hit(&frame, "Base URL");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: row,
            action: None,
            count: 1,
        }],
    );
    assert!(ui.route_info(&shell.state).editing, "先进入编辑");
    press(&mut ui, &shell, key(KeyCode::Char('x')));

    let frame = render(&mut ui, &shell, 120, 30, 1);
    let row = form_hit(&frame, "Base URL");
    click_at(
        &mut ui,
        &shell,
        &frame,
        row_x(&frame, &row) + 2,
        row_y(&frame, &row),
    );
    assert!(!ui.route_info(&shell.state).editing, "点同行标签要收掉编辑");
    let text = render(&mut ui, &shell, 120, 30, 2).snapshot().text();
    assert!(text.contains("/v1x"), "落值要留住:\n{text}");
}

#[test]
fn clicking_the_input_keeps_the_editor() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    let frame = render(&mut ui, &shell, 120, 30, 0);
    let row = form_hit(&frame, "Base URL");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: row,
            action: None,
            count: 1,
        }],
    );

    let frame = render(&mut ui, &shell, 120, 30, 1);
    let value = value_hit(&frame, "Base URL");
    click_at(
        &mut ui,
        &shell,
        &frame,
        row_x(&frame, &value) + 2,
        row_y(&frame, &value),
    );
    assert!(
        ui.route_info(&shell.state).editing,
        "点输入框本身要保持编辑"
    );
}

#[test]
fn clicking_blank_space_settles_the_edit() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    let frame = render(&mut ui, &shell, 120, 30, 0);
    let row = form_hit(&frame, "Base URL");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: row,
            action: None,
            count: 1,
        }],
    );
    assert!(ui.route_info(&shell.state).editing, "先进入编辑");
    let frame = render(&mut ui, &shell, 120, 30, 1);
    click_at(&mut ui, &shell, &frame, 0, 0);
    assert!(!ui.route_info(&shell.state).editing, "点空白也要收掉编辑");
}

#[test]
fn a_blur_without_a_change_still_ends_editing() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    let frame = render(&mut ui, &shell, 120, 30, 0);
    let row = form_hit(&frame, "Base URL");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: row,
            action: None,
            count: 1,
        }],
    );
    assert!(ui.route_info(&shell.state).editing, "先进入编辑");
    // 一个字都没改就点屏上空白：落值没有内容可改，焦点也要收掉，
    // 否则光标留在输入框上、下一键还落进半开的编辑态
    ui.dispatch(
        &shell.state,
        &[Effect::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::Up(tui_input::MouseButton::Left),
            x: 0,
            y: 0,
            modifiers: Modifiers::NONE,
        })],
    );
    assert!(!ui.route_info(&shell.state).editing, "点空白要收掉编辑");
}

#[test]
fn the_model_editor_blurs_by_the_same_rule() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    open_card(&shell, &mut ui);
    let frame = render(&mut ui, &shell, 120, 30, 1);
    let id = form_hit(&frame, "Mock 1");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id,
            action: None,
            count: 2,
        }],
    );

    // 面板第 1 行是显示名称：单击进编辑，再点标签收掉
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: "providers:form:1".to_owned(),
            action: None,
            count: 1,
        }],
    );
    assert!(ui.route_info(&shell.state).editing, "面板字段单击进编辑");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: "providers:form:1".to_owned(),
            action: None,
            count: 1,
        }],
    );
    assert!(
        !ui.route_info(&shell.state).editing,
        "点面板字段的标签要收掉编辑"
    );

    // 值区保持聚焦，点空白再收掉
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: "providers:form:1".to_owned(),
            action: None,
            count: 1,
        }],
    );
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: "providers:form:1:value".to_owned(),
            action: None,
            count: 1,
        }],
    );
    assert!(
        ui.route_info(&shell.state).editing,
        "点面板输入框本身要保持编辑"
    );
    let frame = render(&mut ui, &shell, 120, 30, 2);
    click_at(&mut ui, &shell, &frame, 0, 0);
    assert!(
        !ui.route_info(&shell.state).editing,
        "点面板空白也要收掉编辑"
    );
}

#[test]
fn switching_providers_mid_edit_settles_the_old_draft() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider(), second_provider()]);
    let frame = render(&mut ui, &shell, 120, 30, 0);
    let base = form_hit(&frame, "Base URL");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: base,
            action: None,
            count: 1,
        }],
    );
    press(&mut ui, &shell, key(KeyCode::Char('x')));
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: "providers:row:1".to_owned(),
            action: None,
            count: 1,
        }],
    );
    let text = render(&mut ui, &shell, 120, 30, 1).snapshot().text();
    assert!(text.contains("有未保存修改"), "换供应商要先拦下:\n{text}");
    assert!(
        text.contains("ID mock · 2 个模型"),
        "草稿不该换成 Kimi:\n{text}"
    );
    assert!(
        text.contains("http://127.0.0.1:8080/v1x"),
        "改的值要留在原草稿:\n{text}"
    );
    assert!(!ui.route_info(&shell.state).editing, "编辑态要收掉");
}

#[test]
fn moving_the_list_selection_previews_that_provider() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider(), second_provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    // ←→ 归左栏：换供应商，卡片跟着预览
    press(&mut ui, &shell, key(KeyCode::Right));
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(
        text.contains("ID kimi · 0 个模型"),
        "列表选中要带着卡片走:\n{text}"
    );
}

#[test]
fn the_left_rail_uses_the_sessions_background_and_lights_its_title() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider(), second_provider()]);
    let theme = Theme::default();

    let frame = render(&mut ui, &shell, 120, 30, 0);
    let row = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "providers:row:0")
        .expect("provider row");
    let (x, y) = (row.rect.x + 2, row.rect.y - 2);
    let style = frame.snapshot().style_at(x, y).expect("title cell");
    assert_eq!(style.bg, Some(theme.surface_muted), "左栏要铺同款底色");
    assert_eq!(style.fg, Some(theme.accent), "列表聚焦时标题要亮");
    assert!(style.bold, "选中标题要加粗");

    open_card(&shell, &mut ui);
    let frame = render(&mut ui, &shell, 120, 30, 1);
    let row = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "providers:row:0")
        .expect("provider row");
    let style = frame
        .snapshot()
        .style_at(row.rect.x + 2, row.rect.y - 2)
        .expect("title cell");
    assert_eq!(style.fg, Some(theme.muted), "焦点进卡片后标题退成暗色");
}

#[test]
fn a_dirty_draft_blocks_the_list_from_switching_providers() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider(), second_provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    open_card(&shell, &mut ui);
    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    for ch in "Renamed".chars() {
        press(&mut ui, &shell, key(KeyCode::Char(ch)));
    }
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    // 回列表后再换一条：未保存的草稿不能被换掉
    press(&mut ui, &shell, key(KeyCode::BackTab));
    press(&mut ui, &shell, key(KeyCode::Right));
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(text.contains("Renamed"), "草稿被换掉了:\n{text}");
    assert!(text.contains("有未保存修改"), "底栏要先提示放弃:\n{text}");
}

#[test]
fn the_selected_block_and_primary_keep_their_semantic_colors() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider(), second_provider()]);
    let frame = render(&mut ui, &shell, 120, 30, 0);
    let snapshot = frame.snapshot();
    let theme = ui.theme();
    let text = snapshot.text();
    let lines: Vec<&str> = text.lines().collect();

    let selected = lines
        .iter()
        .position(|line| line.contains("▌ Mock Provider"))
        .expect("selected row") as u16;
    for y in [selected, selected + 1] {
        assert_eq!(
            snapshot.style_at(5, y).and_then(|style| style.bg),
            Some(theme.accent_soft),
            "选中条目的两行都要铺整块底色: y={y}\n{text}"
        );
    }
    assert_ne!(
        snapshot
            .style_at(5, selected + 2)
            .and_then(|style| style.bg),
        Some(theme.accent_soft),
        "未选中的条目不该铺底色:\n{text}"
    );

    let actions = lines
        .iter()
        .position(|line| line.contains("保存"))
        .expect("action bar") as u16;
    let solid = (0..120u16)
        .filter(|x| snapshot.style_at(*x, actions).and_then(|style| style.bg) == Some(theme.accent))
        .count();
    assert!(solid >= 4, "保存应是卡片里唯一的实心块:\n{text}");
    let solid_x = (0..120u16)
        .find(|x| snapshot.style_at(*x, actions).and_then(|style| style.bg) == Some(theme.accent))
        .expect("save button");
    assert!(solid_x > 60, "保存按钮要贴右沿: x={solid_x}\n{text}");
}

#[test]
fn editing_a_provider_field_marks_the_draft_dirty() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    open_card(&shell, &mut ui);
    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    for ch in "Renamed".chars() {
        press(&mut ui, &shell, key(KeyCode::Char(ch)));
    }
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(text.contains("Renamed"), "{text}");
    assert!(text.contains("● 未保存"), "抬头要挂脏标:\n{text}");
    assert!(text.contains("Esc 放弃"), "动作栏要给出放弃:\n{text}");
}

#[test]
fn removing_a_provider_asks_in_a_rounded_panel() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, key(KeyCode::Char('d')));
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(text.contains("确认删除这条供应商？"), "{text}");
    assert!(!text.contains("● 未保存"), "确认框不该改草稿:\n{text}");
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, UiAction::RemoveProvider { id } if id == "mock")),
        "{actions:?}"
    );
}

#[test]
fn the_probe_panel_counts_the_selection_and_applies_it() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, key(KeyCode::Char('r')));
    ui.provider_probed(ProviderProbeResult {
        protocol: Some("openai".to_owned()),
        protocols: vec!["openai".to_owned()],
        base_url: None,
        models: (0..3)
            .map(|index| {
                model(
                    &format!("probe-{index}"),
                    &format!("Probe {index}"),
                    Some(128_000),
                    None,
                )
            })
            .collect(),
        warnings: vec![],
    });
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(
        text.lines().any(|line| line.contains("╭─ 拉取模型")),
        "{text}"
    );
    assert!(text.contains("加入 3 个"), "候选默认全选:\n{text}");
    assert!(text.contains("[x] Probe 0"), "勾选行用 [x]:\n{text}");

    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, key(KeyCode::Char(' ')));
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(text.contains("加入 2 个"), "空格取消一条:\n{text}");
    assert!(text.contains("[ ] Probe 1"), "取消后变 [ ]:\n{text}");

    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(text.contains("Probe 0"), "{text}");
    assert!(!text.contains("Probe 1"), "取消掉的不该进草稿:\n{text}");
    assert!(text.contains("Probe 2"), "没取消的照样进:\n{text}");
    assert!(text.contains("模型 4"), "原有两条加两条:\n{text}");
    assert!(text.contains("● 未保存"), "{text}");
}

#[test]
fn a_space_on_the_image_field_toggles_it() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    render(&mut ui, &shell, 120, 30, 0);
    open_card(&shell, &mut ui);
    for _ in 0..6 {
        press(&mut ui, &shell, key(KeyCode::Down));
    }
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    for _ in 0..4 {
        press(&mut ui, &shell, key(KeyCode::Down));
    }
    press(&mut ui, &shell, key(KeyCode::Char(' ')));
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    let row = text
        .lines()
        .find(|line| line.contains("输入图片"))
        .unwrap_or_default();
    assert!(
        row.contains("开") && !row.contains("关"),
        "图片开关该翻到开:\n{text}"
    );
}

#[test]
fn the_width_boundary_switches_between_list_and_split() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    let narrow = render(&mut ui, &shell, 95, 24, 0).snapshot().text();
    assert!(narrow.contains("供应商"), "{narrow}");
    assert!(!narrow.contains("Base URL"), "95 列仍是单栏:\n{narrow}");
    let wide = render(&mut ui, &shell, 96, 24, 0).snapshot().text();
    assert!(wide.contains("Base URL"), "96 列起分双栏:\n{wide}");
}

#[test]
fn the_new_provider_entry_sits_on_top_of_the_list_and_lights_on_hover() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider(), second_provider()]);
    let frame = render(&mut ui, &shell, 120, 30, 0);
    let new = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "providers:new")
        .expect("new entry");
    let row = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "providers:row:0")
        .expect("first row");
    assert!(new.rect.y < row.rect.y, "新建入口要在列表顶部");

    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("providers:new".to_owned()))],
    );
    let frame = render(&mut ui, &shell, 120, 30, 1);
    assert_eq!(
        frame
            .snapshot()
            .style_at(new.rect.x, new.rect.y)
            .and_then(|style| style.bg),
        Some(ui.theme().hover),
        "新建入口悬停要铺底色"
    );
}

#[test]
fn footer_hints_are_clickable_and_follow_the_focus_ring() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(vec![provider()]);
    let frame = render(&mut ui, &shell, 120, 30, 0);
    assert!(
        frame
            .hits()
            .iter()
            .any(|hit| hit.id == "hint:providers:focus"),
        "底栏提示要登记命中区"
    );
    let text = frame.snapshot().text();
    let footer = text.lines().last().unwrap_or_default();
    assert!(footer.contains("n 新建供应商"), "{footer}");
    assert!(footer.contains("d 删除供应商"), "{footer}");
    assert!(!footer.contains("a 添加模型"), "{footer}");
    assert!(!footer.contains("r 拉取模型"), "{footer}");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: "hint:providers:focus".to_owned(),
            action: None,
            count: 1,
        }],
    );
    let frame = render(&mut ui, &shell, 120, 30, 1);
    let form = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "providers:form:0")
        .expect("卡片首行");
    assert_eq!(
        frame
            .snapshot()
            .style_at(form.rect.x, form.rect.y)
            .and_then(|style| style.bg),
        Some(ui.theme().accent_soft),
        "点 Tab 提示要把焦点交给卡片"
    );
    let text = frame.snapshot().text();
    let footer = text.lines().last().unwrap_or_default();
    assert!(footer.contains("a 添加模型"), "{footer}");
    assert!(footer.contains("r 拉取模型"), "{footer}");
    assert!(!footer.contains("n 新建供应商"), "{footer}");
    assert!(!footer.contains("d 删除供应商"), "{footer}");
}

#[test]
fn wheel_scrolls_the_left_window_without_moving_the_selection() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    let providers = (0..20)
        .map(|index| {
            let mut provider = provider();
            provider.id = format!("p{index}");
            provider.label = format!("P{index}");
            provider
        })
        .collect();
    ui.providers_loaded(providers);
    render(&mut ui, &shell, 120, 30, 0);
    ui.dispatch(
        &shell.state,
        &[Effect::Scroll {
            point: Point { x: 3, y: 3 },
            target: Some("providers:row:0".to_owned()),
            lines: 3,
        }],
    );
    let frame = render(&mut ui, &shell, 120, 30, 1);
    let hits = frame.hits();
    assert!(
        !hits.iter().any(|hit| hit.id == "providers:row:0"),
        "窗口下移后首行离开可见区"
    );
    assert!(
        hits.iter().any(|hit| hit.id == "providers:row:3"),
        "窗口下移三行"
    );
    assert!(
        frame.snapshot().text().contains("ID p0 · 2 个模型"),
        "滚轮不移动选中项"
    );
}

#[test]
fn an_empty_provider_list_does_not_leak_the_locale_key() {
    let (shell, mut ui) = open_manage(manage_caps());
    ui.manage_support_loaded(ManageSupport {
        provider: Some(provider_support()),
        models: model_support(),
    });
    ui.providers_loaded(Vec::new());
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(text.contains("暂无供应商"), "{text}");
    assert!(!text.contains("providers.empty_hint"), "{text}");
}

fn second_provider() -> ProviderSpec {
    ProviderSpec {
        id: "kimi".to_owned(),
        label: "Kimi".to_owned(),
        protocol: Some("openai".to_owned()),
        base_url: Some("https://api.moonshot.cn/v1".to_owned()),
        headers: BTreeMap::new(),
        has_key: false,
        editable: true,
        removable: true,
        models: Vec::new(),
    }
}
