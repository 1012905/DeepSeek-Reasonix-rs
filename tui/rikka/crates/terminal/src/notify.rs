//! Terminal notification sequences. Unknown terminals fall back to BEL.

use std::env;

use tui_core::floor_boundary;

use crate::osc::{osc, wrap_multiplexer};

const BEL: &str = "\x07";
const BUDGET: usize = 1800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    Osc777,
    Osc99,
    Osc9,
    Bell,
}

pub fn notification(title: &str, body: &str) -> String {
    let term_program = env::var("TERM_PROGRAM").unwrap_or_default();
    let term = env::var("TERM").unwrap_or_default();
    let method = method(
        &term_program,
        &term,
        &env::var("LC_TERMINAL").unwrap_or_default(),
        env::var_os("KITTY_WINDOW_ID").is_some(),
        env::var_os("WEZTERM_PANE").is_some(),
        env::var_os("WT_SESSION").is_some(),
    );
    let sequence = sequence(method, title, body);
    if method == Method::Bell {
        return sequence;
    }
    if env::var_os("TMUX").is_some() || env::var_os("STY").is_some() {
        wrap_multiplexer(&sequence)
    } else {
        sequence
    }
}

fn method(
    term_program: &str,
    term: &str,
    lc_terminal: &str,
    kitty_window: bool,
    wezterm_pane: bool,
    windows_terminal: bool,
) -> Method {
    let program = term_program.to_ascii_lowercase();
    let term = term.to_ascii_lowercase();
    // tmux/screen 会盖掉 TERM_PROGRAM，iTerm2 仍会留下 LC_TERMINAL
    let iterm = program == "iterm.app" || lc_terminal.eq_ignore_ascii_case("iterm2");
    if wezterm_pane || program == "wezterm" || program == "ghostty" {
        Method::Osc777
    } else if kitty_window || term.contains("kitty") || term.contains("ghostty") {
        Method::Osc99
    } else if windows_terminal || iterm || program == "warpterminal" || program == "warp" {
        Method::Osc9
    } else {
        Method::Bell
    }
}

fn sequence(method: Method, title: &str, body: &str) -> String {
    match method {
        Method::Osc777 => {
            let title = truncate(title, BUDGET / 3);
            let body = truncate(body, BUDGET - title.len());
            osc(&["777", "notify", title, body])
        }
        Method::Osc99 => {
            let full = format!("{title}: {body}");
            let text = truncate(&full, BUDGET);
            osc(&["99", "", text])
        }
        Method::Osc9 => {
            let full = format!("{title}: {body}");
            let text = truncate(&full, BUDGET);
            osc(&["9", text])
        }
        Method::Bell => BEL.to_owned(),
    }
}

fn truncate(text: &str, max: usize) -> &str {
    &text[..floor_boundary(text, max)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn methods_follow_the_terminal_environment() {
        assert_eq!(
            method("WezTerm", "xterm-256color", "", false, false, false),
            Method::Osc777
        );
        assert_eq!(
            method("ghostty", "xterm-ghostty", "", false, false, false),
            Method::Osc777
        );
        assert_eq!(
            method("", "xterm-kitty", "", true, false, false),
            Method::Osc99
        );
        assert_eq!(
            method("iTerm.app", "xterm-256color", "", false, false, false),
            Method::Osc9
        );
        assert_eq!(
            method("", "xterm-256color", "", false, false, true),
            Method::Osc9
        );
        assert_eq!(
            method("", "xterm-256color", "", false, false, false),
            Method::Bell
        );
        // tmux 把 TERM_PROGRAM 改成 tmux；LC_TERMINAL 仍能认出 iTerm2
        assert_eq!(
            method("tmux", "screen-256color", "iTerm2", false, false, false),
            Method::Osc9
        );
    }

    #[test]
    fn sequences_are_sanitized_and_terminated() {
        let osc9 = sequence(Method::Osc9, "done", "session\x1b]2;evil");
        assert!(osc9.starts_with("\x1b]9;done: session]2;evil"));
        assert!(osc9.ends_with(BEL) || osc9.ends_with("\x1b\\"));
        assert_eq!(sequence(Method::Bell, "done", "body"), BEL);
        let osc777 = sequence(Method::Osc777, "done", "body");
        assert!(osc777.starts_with("\x1b]777;notify;done;body"));
    }

    #[test]
    fn long_text_is_truncated_on_a_character_boundary() {
        let text = "你好".repeat(1000);
        let sequence = sequence(Method::Osc9, "title", &text);
        assert!(sequence.len() < 2048);
        assert!(sequence.ends_with(BEL) || sequence.ends_with("\x1b\\"));
    }
}
