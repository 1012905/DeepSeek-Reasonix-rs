//! The environment a git subprocess runs with (Go `Env`), and the bounded
//! first line of what git printed for a person to read.
//!
//! `GIT_EXTERNAL_DIFF` and `GIT_SSH_COMMAND` are the user's own and stay:
//! `--no-ext-diff` outranks the former, and the latter reaches only `git push`,
//! whose destination `gitpush::classify` pins to https, ssh, or git.

use reasonix_core::secrets::process_env;

/// Ambient locations that override a repository's pinned identity (Go
/// `storageOverride`). A trusted caller can still append an explicit private
/// index or object directory after the argv is built.
pub fn storage_override(name: &str) -> bool {
    matches!(
        name,
        "GIT_INDEX_FILE" | "GIT_OBJECT_DIRECTORY" | "GIT_ALTERNATE_OBJECT_DIRECTORIES"
    )
}

/// The pathspec-selection flags whose ambient values must not reinterpret a
/// host caller's exact pathspecs or expand an admitted scope.
const PATHSPEC_FLAGS: &[&str] = &[
    "GIT_LITERAL_PATHSPECS",
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];

/// Whether one `NAME=value` entry of the ambient environment may reach git.
/// Pure, so the drop list is checkable without rewriting the process.
pub fn env_keeps(entry: &str) -> bool {
    let name = entry.split('=').next().unwrap_or_default().to_uppercase();
    !(PATHSPEC_FLAGS.contains(&name.as_str()) || storage_override(&name))
}

/// The child environment: the filtered process environment minus anything that
/// reinterprets operands or overrides the pinned repository, plus the three
/// pins that keep a read a read.
pub fn git_env() -> Vec<String> {
    let mut env: Vec<String> = process_env().into_iter().filter(|e| env_keeps(e)).collect();
    // A read-only probe must not take the index lock; a credential prompt would
    // block on a terminal the TUI owns; a missing object is an error, never a
    // fetch through the repository's remote configuration.
    env.push("GIT_OPTIONAL_LOCKS=0".to_owned());
    env.push("GIT_TERMINAL_PROMPT=0".to_owned());
    env.push("GIT_NO_LAZY_FETCH=1".to_owned());
    env
}

/// The first printable line git wrote, bounded to 160 bytes (Go `firstLine`).
/// It is shown to a person, so control characters are dropped and a long
/// traceback is cut rather than forwarded whole.
pub fn first_line(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let trimmed = text.trim();
    let line = trimmed.split('\n').next().unwrap_or_default();
    let filtered: String = line
        .chars()
        .filter(|c| !(*c < ' ' || *c == '\u{7f}'))
        .collect();
    take_bytes(&filtered, 160)
}

/// Cuts to `limit` bytes on a character boundary. Go slices bytes and can leave
/// half a rune; a Rust `String` cannot, so the boundary wins.
fn take_bytes(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}
