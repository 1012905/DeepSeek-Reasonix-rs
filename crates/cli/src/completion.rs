//! Shell completion registry: the static command/flag tree and the prefix
//! matcher behind the hidden `__complete` protocol.
//!
//! Parity target: `internal/frontend/cli/shell_completion.go:12-642`. Model
//! names and session ids are not listed here: they arrive through the injected
//! [`ValueKind`] callback, mirroring `runtimeCompletionValues`. The
//! production source — [`runtime_values`] — reads the layered config for
//! configured model refs and the state-root session store for branch ids; the
//! process entry installs it through [`CompletionValues`].

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use reasonix_config::{RootEnv, RootId};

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

/// Production dynamic provider for surfaces whose backends have not migrated:
/// every kind answers empty.
pub fn empty_dynamic(kind: ValueKind) -> Vec<String> {
    let _ = kind;
    Vec::new()
}

/// The host's dynamic value source for `__complete` (Go
/// `runtimeCompletionValues`). The process entry installs the config/session
/// backed [`runtime_values_for_process`]; tests inject fixed lists.
#[derive(Clone)]
pub struct CompletionValues {
    source: Arc<dyn Fn(ValueKind) -> Vec<String> + Send + Sync>,
}

impl CompletionValues {
    /// Wraps one host-side source.
    pub fn new(source: impl Fn(ValueKind) -> Vec<String> + Send + Sync + 'static) -> Self {
        Self {
            source: Arc::new(source),
        }
    }

    /// The candidates of one kind, in the order the source returned them.
    pub fn values(&self, kind: ValueKind) -> Vec<String> {
        (self.source)(kind)
    }
}

impl std::fmt::Debug for CompletionValues {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CompletionValues")
            .field(&"<host source>")
            .finish()
    }
}

/// `runtimeCompletionValues`: the production candidates for one kind.
///
/// Model refs come from the layered config the same way `modelRefs` reads it:
/// every configured provider contributes `name/model` for its likely chat
/// models. Session ids come from the listing of the state-root session store,
/// stemmed by [`crate::session_query::branch_id`] (`completionSessionIDs`).
pub fn runtime_values(kind: ValueKind, binding: &RootEnv, workspace_root: &Path) -> Vec<String> {
    match kind {
        ValueKind::ModelValue => model_refs(binding, workspace_root),
        ValueKind::SessionValue => session_ids(binding, workspace_root),
        _ => Vec::new(),
    }
}

/// The process-backed production source the `reasonix` entry installs.
pub fn runtime_values_for_process(kind: ValueKind) -> Vec<String> {
    let binding = RootEnv::process();
    let workspace_root = std::env::current_dir().unwrap_or_default();
    runtime_values(kind, &binding, &workspace_root)
}

/// `modelRefs`: configured providers' likely chat models as `name/model`.
fn model_refs(binding: &RootEnv, workspace_root: &Path) -> Vec<String> {
    let config = reasonix_config::root_load::load_for_root(
        binding,
        workspace_root,
        reasonix_config::root_load::LoadForRootOptions::default(),
    );
    let mut out = Vec::new();
    for provider in &config.providers {
        if !provider.configured(&provider.resolved_api_key) {
            continue;
        }
        for model in provider.model_list() {
            if is_likely_chat_model(&model) {
                out.push(format!("{}/{}", provider.name, model));
            }
        }
    }
    out
}

/// `completionSessionIDs`: every branch id in the current workspace's session
/// store, most recently active first, mirroring
/// `clisession.DirFor("")` → `boot.ResolveWorkspaceRoot("")` → the project's
/// `<state root>/projects/<slug>/sessions`. The nearest `.git` marker (or the
/// cwd when there is none) names the workspace; a blank cwd falls back to the
/// global store, exactly as the reference does when `Getwd` fails. An
/// unreadable or absent store answers empty, never an error.
fn session_ids(binding: &RootEnv, cwd: &Path) -> Vec<String> {
    let root = nearest_git_root(cwd).unwrap_or_else(|| cwd.to_path_buf());
    let dir = reasonix_session::paths::session_dir_for(
        &binding.dir(RootId::State),
        &root.to_string_lossy(),
    );
    let Ok(ordered) = reasonix_state::sessionstore::session_order::list_session_order(&dir) else {
        return Vec::new();
    };
    ordered
        .iter()
        .map(|session| crate::session_query::branch_id(&session.path))
        .collect()
}

/// `boot.nearestGitRoot` (`boot.go:322-337`): the closest ancestor of `start`
/// carrying a `.git` marker — a directory or a worktree's gitfile.
fn nearest_git_root(start: &Path) -> Option<std::path::PathBuf> {
    let mut dir = start.to_path_buf();
    loop {
        let marker = dir.join(".git");
        if marker.is_file() || marker.is_dir() {
            return Some(dir);
        }
        let parent = dir.parent()?;
        if parent == dir {
            return None;
        }
        dir = parent.to_path_buf();
    }
}

/// `IsLikelyChatModel`: whether a model id looks like something you can hold a
/// conversation with. The OpenAI-compatible `/models` API carries no modality
/// metadata, so the name is the only signal; `voice` is deliberately not a
/// non-chat term.
fn is_likely_chat_model(model: &str) -> bool {
    let model = model.trim();
    if model.is_empty() {
        return false;
    }
    let lower = model.to_lowercase();
    for compound in ["text-embedding", "text-to-speech", "speech-to-text"] {
        if lower.contains(compound) {
            return false;
        }
    }
    const NON_CHAT_TOKENS: [&str; 12] = [
        "asr",
        "stt",
        "tts",
        "whisper",
        "embedding",
        "embeddings",
        "embed",
        "moderation",
        "rerank",
        "reranker",
        "dall",
        "transcription",
    ];
    let tokens: Vec<&str> = lower
        .split(['-', '_', '.', '/', ':'])
        .filter(|token| !token.is_empty())
        .collect();
    !tokens.iter().any(|token| NON_CHAT_TOKENS.contains(token))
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
    fn chat_model_filter_matches_the_reference_matrix() {
        for model in [
            "mimo-v2.5",
            "mimo-v2.5-pro",
            "mimo-v2-pro",
            "mimo-v2-omni",
            "deepseek-v4-flash",
            "gpt-4o",
            "gpt-4o-mini",
            "claude-3.5-sonnet",
            "qwen-max",
            "voice-chat-model",
            "gpt-4o-voice",
        ] {
            assert!(is_likely_chat_model(model), "{model} is a chat model");
        }
        for model in [
            "",
            "   ",
            "mimo-v2.5-asr",
            "mimo-v2.5-tts",
            "mimo-v2.5-tts-voice",
            "mimo-v2-tts-voiceclone",
            "mimo-v2-tts-voicedesign",
            "tts-1",
            "whisper-1",
            "text-embedding-3-small",
            "text-embedding-ada-002",
            "text-moderation-stable",
            "rerank-v1",
            "bge-reranker-v2",
            "jina-reranker-v3",
            "text-embeddings-inference",
            "nomic-embed-text",
            "dall-e-3",
            "text-to-speech-v1",
            "speech-to-text-v2",
        ] {
            assert!(!is_likely_chat_model(model), "{model} is not a chat model");
        }
    }

    /// A disposable Reasonix home: the stated home is also the state root,
    /// so `<home>/sessions` is the store the production source lists.
    fn scratch_home(name: &str) -> std::path::PathBuf {
        let home = std::env::temp_dir().join(format!(
            "reasonix-completion-values-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).expect("scratch home");
        home
    }

    #[test]
    fn model_refs_read_configured_providers_and_skip_non_chat_models() {
        let home = scratch_home("models");
        std::fs::write(
            home.join("config.toml"),
            r#"
[[providers]]
name = "gateway"
kind = "openai"
base_url = "http://127.0.0.1:8080/v1"
models = ["gpt-4o", "gpt-4o-mini", "whisper-1", "tts-1"]

[[providers]]
name = "audio"
kind = "openai"
base_url = "http://127.0.0.1:8081/v1"
models = ["mimo-v2.5-asr"]
"#,
        )
        .expect("write config");
        let binding = RootEnv::for_home(&home.to_string_lossy());

        let values = runtime_values(ValueKind::ModelValue, &binding, &home);
        assert_eq!(values, vec!["gateway/gpt-4o", "gateway/gpt-4o-mini"]);
        assert!(runtime_values(ValueKind::NoValue, &binding, &home).is_empty());
    }

    #[test]
    fn session_ids_are_the_branch_ids_of_the_workspace_session_store() {
        let home = scratch_home("sessions");
        let workspace = home.join("proj");
        std::fs::create_dir_all(&workspace).expect("workspace dir");
        let sessions =
            reasonix_session::paths::session_dir_for(&home, &workspace.to_string_lossy());
        std::fs::create_dir_all(&sessions).expect("project sessions dir");
        for name in ["20260101-000000-alpha.jsonl", "20260102-000000-beta.jsonl"] {
            std::fs::write(
                sessions.join(name),
                b"{\"role\":\"user\",\"content\":\"hello\"}\n",
            )
            .expect("write transcript");
        }
        let binding = RootEnv::for_home(&home.to_string_lossy());

        let mut got = runtime_values(ValueKind::SessionValue, &binding, &workspace);
        got.sort();
        assert_eq!(got, vec!["20260101-000000-alpha", "20260102-000000-beta"]);
    }

    /// A cwd below a repository lists the repository's project store, exactly
    /// like `boot.ResolveWorkspaceRoot("")` walking to the nearest `.git`.
    #[test]
    fn a_nested_cwd_lists_the_git_root_s_project_sessions() {
        let home = scratch_home("git-root");
        let repo = home.join("repo");
        let nested = repo.join("crates").join("cli");
        std::fs::create_dir_all(&nested).expect("nested cwd");
        std::fs::create_dir_all(repo.join(".git")).expect("git marker");
        let sessions = reasonix_session::paths::session_dir_for(&home, &repo.to_string_lossy());
        std::fs::create_dir_all(&sessions).expect("project sessions dir");
        std::fs::write(
            sessions.join("20260103-000000-gamma.jsonl"),
            b"{\"role\":\"user\",\"content\":\"hi\"}\n",
        )
        .expect("write transcript");
        let binding = RootEnv::for_home(&home.to_string_lossy());

        assert_eq!(
            runtime_values(ValueKind::SessionValue, &binding, &nested),
            vec!["20260103-000000-gamma"]
        );
    }

    #[test]
    fn an_absent_session_store_answers_empty_instead_of_failing() {
        let home = scratch_home("no-sessions");
        let workspace = home.join("empty-proj");
        std::fs::create_dir_all(&workspace).expect("workspace dir");
        let binding = RootEnv::for_home(&home.to_string_lossy());
        assert!(runtime_values(ValueKind::SessionValue, &binding, &workspace).is_empty());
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
