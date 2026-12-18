//! `--demo`：终端心跳与演示适配器身份

use std::error::Error;

use tui_input::{InputEvent, KeyCode};
use tui_model::{AdapterInfo, CapabilitySet, caps};
use tui_shell::AppState;
use tui_terminal::TerminalSession;
use tui_ui::Ui;

use crate::host::clock::now_ms;

pub(crate) fn run() -> Result<(), Box<dyn Error>> {
    let capabilities = CapabilitySet::new()
        .with(caps::CHAT_STREAM)
        .with(caps::CHAT_TOOLS)
        .with(caps::MODELS_LIST)
        .with(caps::SESSIONS_LIST)
        .with(caps::COMMANDS_INVOKE);
    let state = AppState::new(adapter_info(), capabilities);
    let mut ui = Ui::new();
    ui.set_logo(crate::app::logo::product_logo());
    let mut session = TerminalSession::enter()?;
    let (width, height) = session.size()?;
    ui.set_viewport(width);
    loop {
        ui.sync(&state);
        let frame = ui.render(&state, width, height, now_ms());
        session.draw_frame(&frame)?;
        let event = session.read_event()?;
        if should_quit(&event) {
            break;
        }
    }
    Ok(())
}

pub(crate) fn adapter_info() -> AdapterInfo {
    AdapterInfo {
        id: "demo".to_owned(),
        name: "Demo Adapter".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    }
}

fn should_quit(event: &InputEvent) -> bool {
    match event {
        InputEvent::Key(key) => {
            matches!(key.code, KeyCode::Esc | KeyCode::Char('q'))
                || (key.modifiers.ctrl && matches!(key.code, KeyCode::Char('c')))
        }
        _ => false,
    }
}
