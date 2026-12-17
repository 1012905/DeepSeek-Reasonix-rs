//! 默认键位表：全局、编辑、对话、文件树、文件选择器与转录屏绑定。

use tui_input::{
    CHAT, Chord, EDITOR, EditCommand, FILE_PICKER, FILES, GLOBAL, KeyCode, Keymap, KillTarget,
    LAUNCHPAD, Modifiers, Motion, TRANSCRIPT,
};

use super::Action;

pub fn default_keymap() -> Keymap<Action> {
    let ctrl = Modifiers::ctrl();
    let shift = Modifiers::shift();
    let ctrl_shift = Modifiers {
        shift: true,
        ctrl: true,
        alt: false,
    };
    let move_to = |motion, extend| Action::Edit(EditCommand::Move { motion, extend });
    let global = [
        // Ctrl+C 在输入层先转成 `ControlC`，不占键位；Ctrl+D 是显式退出
        (Chord::new(KeyCode::Char('d'), ctrl), Action::Quit),
        (
            Chord::new(KeyCode::Char('a'), ctrl),
            Action::Edit(EditCommand::SelectAll),
        ),
        (
            Chord::new(KeyCode::Char('z'), ctrl),
            Action::Edit(EditCommand::Undo),
        ),
        (
            Chord::new(KeyCode::Char('z'), ctrl_shift),
            Action::Edit(EditCommand::Redo),
        ),
        (
            Chord::new(KeyCode::Char('y'), ctrl),
            Action::Edit(EditCommand::Redo),
        ),
        // 词的左右移动走 Ctrl+方向：Alt+方向留给列焦点
        (
            Chord::new(KeyCode::Left, ctrl),
            move_to(Motion::WordBack, false),
        ),
        (
            Chord::new(KeyCode::Right, ctrl),
            move_to(Motion::WordForward, false),
        ),
        (Chord::new(KeyCode::Home, ctrl), Action::ScrollTop),
        (Chord::new(KeyCode::End, ctrl), Action::ScrollBottom),
        (Chord::new(KeyCode::Char('r'), ctrl), Action::OpenHistory),
        (
            Chord::new(KeyCode::Char('g'), ctrl),
            Action::OpenExternalEditor,
        ),
        (
            Chord::new(KeyCode::Char('e'), ctrl_shift),
            Action::ExpandDraft,
        ),
        (
            Chord::new(KeyCode::Char('o'), ctrl),
            Action::ToggleTranscript,
        ),
        (Chord::new(KeyCode::Char('t'), ctrl), Action::OpenTrajectory),
        (
            Chord::new(KeyCode::Char('b'), ctrl),
            Action::ToggleSidePanel,
        ),
        (
            Chord::new(KeyCode::Char('p'), ctrl),
            Action::OpenContextPanel,
        ),
        (Chord::new(KeyCode::PageUp, Modifiers::NONE), Action::PageUp),
        (
            Chord::new(KeyCode::PageDown, Modifiers::NONE),
            Action::PageDown,
        ),
        (
            Chord::new(KeyCode::Enter, Modifiers::NONE),
            Action::SendPrompt,
        ),
        (
            Chord::new(KeyCode::Enter, shift),
            Action::Edit(EditCommand::Newline),
        ),
        (Chord::new(KeyCode::Esc, Modifiers::NONE), Action::Escape),
    ];
    // 编辑态才生效：方向键默认归文本，Shift 扩选，Backspace/Delete 也是编辑命令
    let editor = [
        (
            Chord::new(KeyCode::Left, Modifiers::NONE),
            move_to(Motion::GraphemeBack, false),
        ),
        (
            Chord::new(KeyCode::Right, Modifiers::NONE),
            move_to(Motion::GraphemeForward, false),
        ),
        (
            Chord::new(KeyCode::Up, Modifiers::NONE),
            move_to(Motion::VisualUp, false),
        ),
        (
            Chord::new(KeyCode::Down, Modifiers::NONE),
            move_to(Motion::VisualDown, false),
        ),
        (
            Chord::new(KeyCode::Home, Modifiers::NONE),
            move_to(Motion::LineStart, false),
        ),
        (
            Chord::new(KeyCode::End, Modifiers::NONE),
            move_to(Motion::LineEnd, false),
        ),
        (
            Chord::new(KeyCode::Left, shift),
            move_to(Motion::GraphemeBack, true),
        ),
        (
            Chord::new(KeyCode::Right, shift),
            move_to(Motion::GraphemeForward, true),
        ),
        (
            Chord::new(KeyCode::Up, shift),
            move_to(Motion::VisualUp, true),
        ),
        (
            Chord::new(KeyCode::Down, shift),
            move_to(Motion::VisualDown, true),
        ),
        (
            Chord::new(KeyCode::Home, shift),
            move_to(Motion::LineStart, true),
        ),
        (
            Chord::new(KeyCode::End, shift),
            move_to(Motion::LineEnd, true),
        ),
        (
            Chord::new(KeyCode::Left, ctrl_shift),
            move_to(Motion::WordBack, true),
        ),
        (
            Chord::new(KeyCode::Right, ctrl_shift),
            move_to(Motion::WordForward, true),
        ),
        (
            Chord::new(KeyCode::Backspace, Modifiers::NONE),
            Action::Edit(EditCommand::Backspace),
        ),
        (
            Chord::new(KeyCode::Delete, Modifiers::NONE),
            Action::Edit(EditCommand::Delete),
        ),
        (
            Chord::new(KeyCode::Char('k'), ctrl),
            Action::Edit(EditCommand::Kill(KillTarget::ToLineEnd)),
        ),
        (
            Chord::new(KeyCode::Char('u'), ctrl),
            Action::Edit(EditCommand::Kill(KillTarget::ToLineStart)),
        ),
        (
            Chord::new(KeyCode::Char('w'), ctrl),
            Action::Edit(EditCommand::Kill(KillTarget::WordBefore)),
        ),
        (
            Chord::new(KeyCode::Char('x'), ctrl),
            Action::Edit(EditCommand::Kill(KillTarget::Selection)),
        ),
        (
            Chord::new(KeyCode::Char('y'), ctrl_shift),
            Action::Edit(EditCommand::Yank),
        ),
        (
            Chord::new(KeyCode::Insert, Modifiers::NONE),
            Action::Edit(EditCommand::ToggleReplace),
        ),
    ];
    let transcript = [
        (Chord::new(KeyCode::Up, Modifiers::NONE), Action::ScrollUp),
        (
            Chord::new(KeyCode::Down, Modifiers::NONE),
            Action::ScrollDown,
        ),
        (
            Chord::new(KeyCode::Home, Modifiers::NONE),
            Action::ScrollTop,
        ),
        (
            Chord::new(KeyCode::End, Modifiers::NONE),
            Action::ScrollBottom,
        ),
    ];
    let mut chat = vec![
        (
            Chord::new(KeyCode::Tab, Modifiers::NONE),
            Action::QueueFollowUp,
        ),
        (Chord::new(KeyCode::Enter, ctrl), Action::InterruptAndSend),
    ];
    // 图片粘贴：Windows 的 Ctrl+V 是终端的地盘（到了我们这里只剩文本或空粘贴），
    // 换成 Alt+V；别的平台终端把 Ctrl+V 当普通键送过来，直接占住
    #[cfg(windows)]
    chat.push((
        Chord::new(KeyCode::Char('v'), Modifiers::alt()),
        Action::PasteImage,
    ));
    #[cfg(not(windows))]
    chat.push((Chord::new(KeyCode::Char('v'), ctrl), Action::PasteImage));
    // 输入层把 Shift+Tab 统一成 BackTab；修饰位两种都认，
    // 免得某些前端只给键码不给修饰位。只在有草稿的两屏生效
    let cycle_agent = [
        (
            Chord::new(KeyCode::BackTab, Modifiers::shift()),
            Action::CycleAgent,
        ),
        (
            Chord::new(KeyCode::BackTab, Modifiers::NONE),
            Action::CycleAgent,
        ),
    ];
    // 文件树的屏级键位：解析顺序在 GLOBAL 之前，Ctrl+R/Ctrl+Z 在树里
    // 不再开历史、不再撤销。Ctrl+H 在 win32 记录里被折成 0x08，视图按
    // 带 ctrl 的 Backspace 接住；没开键盘增强的纯 VT 终端仍收不到
    let mut files = vec![
        (Chord::new(KeyCode::Char('r'), ctrl), Action::FilesRefresh),
        (
            Chord::new(KeyCode::Char('h'), ctrl),
            Action::FilesToggleHidden,
        ),
        (
            Chord::new(KeyCode::Char('z'), ctrl),
            Action::FilesToggleChanged,
        ),
        (Chord::new(KeyCode::Enter, ctrl), Action::FilesOpen),
    ];
    // 资源管理器只有 Windows 有；别的平台不占这个键
    #[cfg(windows)]
    files.push((Chord::new(KeyCode::Char('e'), ctrl), Action::FilesReveal));
    // 文件选择器浮层：同一组动作在浮层里先于宿主屏与 GLOBAL 解析。Ctrl+H
    // 在 win32 记录里仍走视图的 Backspace 兜底，这里管键盘增强与 rebind
    let mut file_picker = vec![
        (Chord::new(KeyCode::Char('r'), ctrl), Action::FilesRefresh),
        (
            Chord::new(KeyCode::Char('h'), ctrl),
            Action::FilesToggleHidden,
        ),
    ];
    #[cfg(windows)]
    file_picker.push((Chord::new(KeyCode::Char('e'), ctrl), Action::FilesReveal));
    let mut keymap = Keymap::empty();
    for (chord, action) in global {
        keymap.push(GLOBAL, chord, action);
    }
    for (chord, action) in files {
        keymap.push(FILES, chord, action);
    }
    for (chord, action) in file_picker {
        keymap.push(FILE_PICKER, chord, action);
    }
    for (chord, action) in chat {
        keymap.push(CHAT, chord, action);
    }
    for (chord, action) in cycle_agent {
        keymap.push(CHAT, chord, action.clone());
        keymap.push(LAUNCHPAD, chord, action);
    }
    for (chord, action) in editor {
        keymap.push(EDITOR, chord, action);
    }
    for (chord, action) in transcript {
        keymap.push(TRANSCRIPT, chord, action);
    }
    keymap.push(
        GLOBAL,
        Chord::new(KeyCode::F(1), Modifiers::NONE),
        Action::OpenShortcuts,
    );
    keymap
}
