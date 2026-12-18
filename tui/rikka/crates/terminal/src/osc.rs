//! OSC sequences owned by the terminal crate.
//!
//! Every constructor strips C0/C1 controls from caller text so model output or
//! session titles cannot smuggle extra sequences into the terminal.

use std::env;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;

const BEL: &str = "\x07";
const ST: &str = "\x1b\\";

fn terminator() -> &'static str {
    if env::var("TERM")
        .map(|value| value.contains("kitty"))
        .unwrap_or(false)
    {
        ST
    } else {
        BEL
    }
}

fn sanitize(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .collect()
}

pub fn osc(parts: &[&str]) -> String {
    let payload = parts
        .iter()
        .map(|part| sanitize(part))
        .collect::<Vec<_>>()
        .join(";");
    format!("\x1b]{payload}{}", terminator())
}

pub fn osc52(text: &str) -> String {
    let encoded = BASE64.encode(text.as_bytes());
    osc(&["52", "c", &encoded])
}

pub fn set_title(text: &str) -> String {
    osc(&["0", text])
}

pub fn clear_title() -> String {
    osc(&["0", ""])
}

pub fn hyperlink(url: &str) -> String {
    let safe_url = sanitize(url).replace(' ', "%20");
    if safe_url.is_empty() {
        return link_end();
    }
    let id = fnv1a(&safe_url);
    osc(&["8", &format!("id={id}"), &safe_url])
}

pub fn link_end() -> String {
    osc(&["8", "", ""])
}

/// Wrap a sequence for tmux or GNU screen passthrough.
pub fn wrap_multiplexer(sequence: &str) -> String {
    wrap_for(
        env::var_os("TMUX").is_some(),
        env::var_os("STY").is_some(),
        sequence,
    )
}

fn wrap_for(tmux: bool, screen: bool, sequence: &str) -> String {
    if tmux {
        let escaped = sequence.replace('\x1b', "\x1b\x1b");
        format!("\x1bPtmux;{escaped}{ST}")
    } else if screen {
        format!("\x1bP{sequence}{ST}")
    } else {
        sequence.to_owned()
    }
}

fn fnv1a(text: &str) -> String {
    let mut hash = 0x811c_9dc5u32;
    for byte in text.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc_strips_control_characters() {
        let sequence = osc(&["0", "a\u{1b}]2;evil\u{07}b"]);
        assert!(sequence.starts_with("\x1b]0;a]2;evilb"));
        assert!(!sequence.contains("\x1b]2"));
    }

    #[test]
    fn osc52_is_base64_and_selects_clipboard() {
        let sequence = osc52("hello");
        assert!(sequence.starts_with("\x1b]52;c;aGVsbG8="));
        assert!(sequence.ends_with(BEL) || sequence.ends_with(ST));
    }

    #[test]
    fn hyperlink_encodes_spaces_and_has_stable_id() {
        let first = hyperlink("https://example.com/a b");
        let second = hyperlink("https://example.com/a b");
        assert_eq!(first, second);
        assert!(first.contains("https://example.com/a%20b"));
        assert!(first.contains("id="));
    }

    #[test]
    fn multiplexer_wrapping_is_explicit() {
        let sequence = "\x1b]52;c;YQ==\x07";
        let wrapped = wrap_for(true, false, sequence);
        assert!(wrapped.starts_with("\x1bPtmux;"));
        assert!(wrapped.ends_with(ST));
        assert!(wrapped.contains("\x1b\x1b]52"));
        let screen = wrap_for(false, true, sequence);
        assert!(screen.starts_with("\x1bP\x1b]52"));
        assert_eq!(wrap_for(false, false, sequence), sequence);
    }
}
