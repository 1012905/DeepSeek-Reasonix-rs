//! Shell completion registry: the static command/flag tree and the prefix
//! matcher behind the hidden `__complete` protocol.
//!
//! Parity target: `internal/frontend/cli/shell_completion.go:12-642`. Model
//! names and session ids are not listed here: they arrive through the injected
//! [`ValueKind`] callback, mirroring `runtimeCompletionValues`. The production
//! provider returns empty until the config-provider and session-store slices
//! land.

use std::collections::HashSet;

/// What kind of value a flag takes, matching `cliCompletionValueKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    /// Boolean flag: no value follows.
    NoValue,
    /// Value is a fixed static table.
    StaticValue,
    /// Next token may be a value or another flag (`--resume [QUERY]`).
    OptionalValue,
    /// File/path: empty candidates so the shell falls back to file completion.
    PathValue,
    /// Value is a configured model ref from the provider.
    ModelValue,
    /// Value is a session branch id from the session store.
    SessionValue,
}

/// One registered flag, mirroring `cliCompletionFlag`.
#[derive(Clone, Copy, Debug)]
pub struct Flag {
    pub names: &'static [&'static str],
    pub kind: ValueKind,
    pub values: &'static [&'static str],
}

/// One registered command node, mirroring `cliCompletionSpec`.
#[derive(Clone, Copy, Debug)]
pub struct Spec {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub flags: &'static [Flag],
    pub children: &'static [Spec],
}

impl Spec {
    /// Whether the registry knows this flag (or an `--flag=value` inline name).
    pub fn knows_flag(&self, token: &str) -> bool {
        self.lookup_flag(token).is_some()
    }

    /// Whether the registry knows this command name or alias.
    pub fn knows_child(&self, token: &str) -> bool {
        self.lookup_child(token).is_some()
    }

    fn lookup_flag(&self, token: &str) -> Option<(&Flag, bool)> {
        let (name, inline) = match token.split_once('=') {
            Some((before, _)) => (before, true),
            None => (token, false),
        };
        self.flags
            .iter()
            .find(|flag| flag.names.contains(&name))
            .map(|flag| (flag, inline))
    }

    fn lookup_child(&self, token: &str) -> Option<&Spec> {
        self.children
            .iter()
            .find(|child| child.name == token || child.aliases.contains(&token))
    }
}

/// Production dynamic provider: model refs and session ids stay empty until
/// their backends migrate.
pub fn empty_dynamic(kind: ValueKind) -> Vec<String> {
    let _ = kind;
    Vec::new()
}

/// `cliCompletionCandidatesWithValues`: walk the words against the registry,
/// then complete the current token against flags, values, or subcommands.
pub fn candidates(
    root: &Spec,
    cword: i32,
    words: &[String],
    dynamic: &dyn Fn(ValueKind) -> Vec<String>,
) -> Vec<String> {
    if cword < 0 {
        return Vec::new();
    }
    let current = words.get(cword as usize).cloned().unwrap_or_default();
    let limit = (cword as usize).min(words.len());

    let mut ctx = root;
    let mut positional_seen = false;
    let mut awaiting: Option<&Flag> = None;

    for token in words.iter().take(limit).skip(1) {
        if let Some(flag) = awaiting {
            let skip_as_value = flag.kind == ValueKind::OptionalValue
                && token.starts_with('-')
                && !token.starts_with("---");
            awaiting = None;
            if !skip_as_value {
                continue;
            }
        }
        if let Some((flag, inline)) = ctx.lookup_flag(token) {
            if flag.kind != ValueKind::NoValue && !inline {
                awaiting = Some(flag);
            }
            continue;
        }
        if token.starts_with('-') {
            continue;
        }
        let child = if positional_seen {
            None
        } else {
            ctx.lookup_child(token)
        };
        if let Some(child) = child {
            ctx = child;
            continue;
        }
        positional_seen = true;
    }

    if let Some(flag) = awaiting {
        return match flag.kind {
            ValueKind::PathValue => Vec::new(),
            ValueKind::OptionalValue if current.starts_with('-') => {
                let names: Vec<String> = flag_names(ctx);
                filter_prefix(stable_unique(names), &current)
            }
            _ => filter_prefix(stable_unique(flag_values(flag, dynamic)), &current),
        };
    }

    let inline_value = current
        .split_once('=')
        .and_then(|(name, value)| {
            ctx.lookup_flag(name)
                .map(|(flag, _)| (name, value.to_owned(), flag))
        })
        .filter(|(_, _, flag)| flag.kind != ValueKind::NoValue);
    if let Some((name, value, flag)) = inline_value {
        return filter_prefix(flag_values(flag, dynamic), &value)
            .into_iter()
            .map(|candidate| format!("{name}={candidate}"))
            .collect();
    }

    if current.starts_with('-') {
        let names = flag_names(ctx);
        return filter_prefix(stable_unique(names), &current);
    }
    if positional_seen {
        return Vec::new();
    }
    let names: Vec<String> = ctx
        .children
        .iter()
        .map(|child| child.name.to_owned())
        .collect();
    filter_prefix(stable_unique(names), &current)
}

fn flag_names(ctx: &Spec) -> Vec<String> {
    ctx.flags
        .iter()
        .flat_map(|flag| flag.names.iter())
        .map(|name| (*name).to_owned())
        .collect()
}

fn flag_values(flag: &Flag, dynamic: &dyn Fn(ValueKind) -> Vec<String>) -> Vec<String> {
    match flag.kind {
        ValueKind::StaticValue => stable_unique(
            flag.values
                .iter()
                .map(|value| (*value).to_owned())
                .collect(),
        ),
        ValueKind::OptionalValue => {
            let mut out: Vec<String> = flag
                .values
                .iter()
                .map(|value| (*value).to_owned())
                .collect();
            out.extend(dynamic(ValueKind::SessionValue));
            stable_unique(out)
        }
        ValueKind::PathValue => Vec::new(),
        ValueKind::ModelValue | ValueKind::SessionValue => stable_unique(dynamic(flag.kind)),
        ValueKind::NoValue => Vec::new(),
    }
}

fn stable_unique(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for value in values {
        let trimmed = value.trim().to_owned();
        if trimmed.is_empty() || !seen.insert(trimmed.clone()) {
            continue;
        }
        out.push(trimmed);
    }
    out
}

fn filter_prefix(values: Vec<String>, prefix: &str) -> Vec<String> {
    values
        .into_iter()
        .filter(|value| value.starts_with(prefix))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(words: &[&str]) -> Vec<String> {
        words.iter().map(|&word| word.to_owned()).collect()
    }

    fn no_dynamic(_: ValueKind) -> Vec<String> {
        Vec::new()
    }

    #[test]
    fn root_and_nested_prefix_matches_keep_registry_order() {
        let root = crate::completion_tree::root_spec();
        let got = candidates(root, 1, &words(&["reasonix", "co"]), &no_dynamic);
        assert_eq!(got, vec!["config", "completion"]);

        let got = candidates(root, 2, &words(&["reasonix", "mcp", "b"]), &no_dynamic);
        assert_eq!(got, vec!["browse"]);

        let got = candidates(
            root,
            3,
            &words(&["reasonix", "remote", "serve", "st"]),
            &no_dynamic,
        );
        assert_eq!(got, vec!["start", "stop", "status"]);
    }

    #[test]
    fn flag_prefix_matches_at_root_and_subcommand() {
        let root = crate::completion_tree::root_spec();
        let got = candidates(root, 2, &words(&["reasonix", "run", "--m"]), &no_dynamic);
        for want in ["--model", "--max-steps", "--metrics"] {
            assert!(got.contains(&want.to_owned()), "{got:?} missing {want}");
        }
        let got = candidates(root, 1, &words(&["reasonix", "--d"]), &no_dynamic);
        for want in ["--dir", "--dangerously-skip-permissions"] {
            assert!(got.contains(&want.to_owned()), "{got:?} missing {want}");
        }
        let got = candidates(
            root,
            3,
            &words(&["reasonix", "mcp", "add", "--h"]),
            &no_dynamic,
        );
        for want in ["--http", "--header", "--help"] {
            assert!(got.contains(&want.to_owned()), "{got:?} missing {want}");
        }
    }

    #[test]
    fn dynamic_values_come_from_the_injected_provider() {
        let root = crate::completion_tree::root_spec();
        let dynamic = |kind: ValueKind| match kind {
            ValueKind::ModelValue => vec!["deepseek/deepseek-chat", "mimo/mimo-v2"]
                .into_iter()
                .map(String::from)
                .collect(),
            ValueKind::SessionValue => vec!["alpha-session", "beta-session"]
                .into_iter()
                .map(String::from)
                .collect(),
            _ => Vec::new(),
        };

        let got = candidates(
            root,
            3,
            &words(&["reasonix", "run", "--model", "deep"]),
            &dynamic,
        );
        assert_eq!(got, vec!["deepseek/deepseek-chat"]);

        let got = candidates(root, 1, &words(&["reasonix", "--model=mi"]), &dynamic);
        assert_eq!(got, vec!["--model=mimo/mimo-v2"]);

        let got = candidates(root, 2, &words(&["reasonix", "--resume", "b"]), &dynamic);
        assert_eq!(got, vec!["beta-session"]);
    }

    #[test]
    fn matching_is_case_sensitive_and_unknown_tokens_do_not_complete() {
        let root = crate::completion_tree::root_spec();
        let got = candidates(root, 1, &words(&["reasonix", "RUN"]), &no_dynamic);
        assert!(got.is_empty());

        let got = candidates(root, 1, &words(&["reasonix", "zzz"]), &no_dynamic);
        assert!(got.is_empty());

        let got = candidates(root, 2, &words(&["reasonix", "run", "--zzz"]), &no_dynamic);
        assert!(got.is_empty());

        let got = candidates(root, 2, &words(&["reasonix", "run", "extra"]), &no_dynamic);
        assert!(got.is_empty());
    }

    #[test]
    fn optional_resume_lets_a_following_flag_complete() {
        let root = crate::completion_tree::root_spec();
        let dynamic = |kind: ValueKind| match kind {
            ValueKind::SessionValue => vec!["alpha-session"]
                .into_iter()
                .map(String::from)
                .collect(),
            _ => Vec::new(),
        };

        let got = candidates(root, 2, &words(&["reasonix", "--resume", "--m"]), &dynamic);
        assert!(got.contains(&"--model".to_owned()));

        let got = candidates(root, 1, &words(&["reasonix", "--resume=a"]), &dynamic);
        assert!(got.contains(&"--resume=alpha-session".to_owned()));
    }

    #[test]
    fn required_resume_does_not_release_the_next_flag() {
        let root = crate::completion_tree::root_spec();
        let dynamic = |kind: ValueKind| match kind {
            ValueKind::SessionValue => vec!["alpha-session", "beta-session"]
                .into_iter()
                .map(String::from)
                .collect(),
            _ => Vec::new(),
        };

        let got = candidates(
            root,
            3,
            &words(&["reasonix", "run", "--resume", "--m"]),
            &dynamic,
        );
        assert!(!got.contains(&"--model".to_owned()));
        assert!(got.is_empty());

        let got = candidates(
            root,
            3,
            &words(&["reasonix", "run", "--resume", "b"]),
            &dynamic,
        );
        assert_eq!(got, vec!["beta-session"]);

        let got = candidates(
            root,
            3,
            &words(&["reasonix", "serve", "--resume", "a"]),
            &dynamic,
        );
        assert!(got.is_empty());
        assert!(!got.contains(&"alpha-session".to_owned()));

        let got = candidates(
            root,
            2,
            &words(&["reasonix", "run", "--resume=b"]),
            &dynamic,
        );
        assert_eq!(got, vec!["--resume=beta-session"]);
    }

    #[test]
    fn path_flags_return_empty_for_shell_file_fallback() {
        let root = crate::completion_tree::root_spec();
        let dynamic = |_: ValueKind| vec!["should-not-appear".to_owned()];
        let got = candidates(
            root,
            3,
            &words(&["reasonix", "run", "--dir", "do"]),
            &dynamic,
        );
        assert!(got.is_empty());
    }

    #[test]
    fn task_operation_flag_sets_are_isolated() {
        let root = crate::completion_tree::root_spec();
        let got = candidates(
            root,
            3,
            &words(&["reasonix", "task", "status", "--p"]),
            &no_dynamic,
        );
        assert!(!got.contains(&"--project-root".to_owned()));
        let got = candidates(
            root,
            3,
            &words(&["reasonix", "task", "status", "--j"]),
            &no_dynamic,
        );
        assert!(got.contains(&"--json".to_owned()));

        let got = candidates(
            root,
            3,
            &words(&["reasonix", "task", "events", "--"]),
            &no_dynamic,
        );
        for want in ["--json", "--jsonl", "--after", "--follow", "--dir"] {
            assert!(got.contains(&want.to_owned()), "{got:?} missing {want}");
        }
        assert!(!got.contains(&"--project-root".to_owned()));

        let got = candidates(
            root,
            3,
            &words(&["reasonix", "task", "stop", "--"]),
            &no_dynamic,
        );
        for want in [
            "--expected-version",
            "--reason",
            "--idempotency-key",
            "--json",
            "--dir",
        ] {
            assert!(got.contains(&want.to_owned()), "{got:?} missing {want}");
        }

        let got = candidates(
            root,
            3,
            &words(&["reasonix", "task", "list", "--p"]),
            &no_dynamic,
        );
        assert!(got.contains(&"--project-root".to_owned()));

        let got = candidates(
            root,
            4,
            &words(&["reasonix", "task", "tmux", "attach", "--s"]),
            &no_dynamic,
        );
        assert!(got.contains(&"--session".to_owned()));
    }
}
