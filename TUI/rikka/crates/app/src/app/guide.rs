//! 引导循环：没有适配器时只开终端渲染空的引导屏，靠启动组选择器重新启动
//!
//! 不启动适配器、不建 `Shell`：`Ui` 需要一个只读 `AppState`，这里给空能力集的
//! 占位身份，能力门控天然全关；引导屏上只有启动组浮层，选中并确认后把启动组
//! 参数交回入口重新开始启动流程，`Ctrl+C` 关掉浮层后再按一次退出程序

use std::error::Error;
use std::time::{Duration, Instant};

use tui_input::{InputRouter, RouteContext};
use tui_model::{AdapterInfo, CapabilitySet};
use tui_render::Frame;
use tui_shell::AppState;
use tui_terminal::{TerminalOptions, TerminalSession};
use tui_ui::{Ui, UiAction, set_language};

use crate::app::ui_loop::RunOutcome;
use crate::config;
use crate::config::settings::{apply_keymap_overrides, resolve_language};
use crate::host::clock::{LocalTime, now_ms};

pub(crate) fn run(
    mut loaded: config::LoadedConfig,
    startup: config::startup::StartupCatalog,
    local_time: LocalTime,
) -> Result<RunOutcome, Box<dyn Error>> {
    set_language(resolve_language(loaded.config.ui.language));
    let themes = config::load_themes(&loaded);
    for warning in &themes.warnings {
        eprintln!("agent-tui: {warning}");
    }
    loaded.config.ui.theme = themes.selected.name.clone();

    let mut ui = Ui::new();
    ui.set_kernels(startup.groups.iter().map(|group| tui_ui::KernelEntry {
        id: group.id.clone(),
        description: group.description.clone(),
    }));
    ui.set_theme_catalog(themes.choices);
    ui.set_theme(themes.selected.theme);
    ui.set_utc_offset(local_time.offset_seconds());
    let mut keymap = tui_shell::default_keymap();
    apply_keymap_overrides(&mut keymap, &loaded.config.keys);
    ui.set_keymap(keymap.clone());
    let mut router = InputRouter::<tui_shell::Action>::new(keymap);
    ui.start_guide();
    let state = AppState::new(
        AdapterInfo {
            id: "guide".to_owned(),
            name: String::new(),
            version: String::new(),
        },
        CapabilitySet::new(),
    );

    let mut restart = None;
    {
        let mut options = TerminalOptions::default();
        options.mouse = options.mouse && loaded.config.ui.mouse;
        #[cfg(feature = "media")]
        {
            // 引导屏不画媒体，不做图片能力探测
            options.image_probe = false;
        }
        let _stderr = crate::host::stderr::redirect().ok();
        let mut terminal = TerminalSession::enter_with(options)?;
        terminal.mark_dirty();
        let mut frame: Option<Frame> = None;
        let mut needs_frame = true;
        let mut last_size = (0u16, 0u16);
        let mut quit = false;
        loop {
            let size = terminal.size()?;
            if tui_terminal::signal::terminate_requested() {
                quit = true;
            }
            if last_size != size {
                needs_frame = true;
            }
            ui.set_viewport(size.0);
            terminal.set_title(&ui.window_title(&state))?;
            if needs_frame || frame.is_none() {
                let _ = ui.sync(&state);
                let next = ui.render(&state, size.0, size.1, now_ms());
                terminal.draw_frame(&next)?;
                frame = Some(next);
                last_size = size;
                needs_frame = false;
            }
            if let Some(event) = terminal.poll_event(Duration::from_millis(16))? {
                if matches!(event, tui_input::InputEvent::Signal(_)) {
                    quit = true;
                } else {
                    needs_frame = true;
                    let info = ui.route_info(&state);
                    let context = RouteContext {
                        overlays: &info.overlays,
                        screen: info.screen,
                        editing: info.editing,
                        edit_keys: info.edit_keys,
                        allow_hover: true,
                        caret: info.caret.as_ref(),
                    };
                    if let Some(frame) = frame.as_ref() {
                        let effects = router.handle(&event, frame, &context, Instant::now());
                        let _ = ui.sync(&state);
                        let outcome = ui.dispatch(&state, &effects);
                        for action in outcome.actions {
                            match action {
                                UiAction::KernelRestart { id } => {
                                    restart = startup.launch(&id);
                                }
                                UiAction::Quit => quit = true,
                                _ => {}
                            }
                        }
                    }
                }
            }
            if quit || restart.is_some() {
                break;
            }
        }
    }
    match restart {
        Some(launch) => Ok(RunOutcome::Restart(launch)),
        None => Ok(RunOutcome::Done),
    }
}
