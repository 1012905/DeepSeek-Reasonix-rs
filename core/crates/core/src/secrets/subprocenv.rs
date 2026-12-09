//! The subprocess environment: `[secrets]` toggles, the credential env key
//! registry, and the child environment builder (reference:
//! internal/base/secrets/redact.go, the env half).
//!
//! A credential-store value never reaches a child, whatever the toggles say.
//! Credential-*named* inherited variables are stripped only when the user
//! opted into `filter_subprocess_env`, because gh, git and npm read their own
//! state from the environment and the default has to keep them working.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use super::credential_key;

/// Go `os.Environ`: `KEY=value` strings, skipping the internal blocks that
/// begin with a separator (Windows keeps `=C:=C:\...` for its own use).
pub fn environ() -> Vec<String> {
    std::env::vars_os()
        .filter_map(|(k, v)| {
            let k = k.to_string_lossy().into_owned();
            if k.is_empty() {
                return None;
            }
            Some(format!("{k}={}", v.to_string_lossy()))
        })
        .collect()
}

/// `[secrets] filter_subprocess_env`, off by default.
static FILTER_SUBPROCESS_ENV: AtomicBool = AtomicBool::new(false);
/// `[secrets] protect_sensitive_files`, off by default. The name-pattern half
/// of the read deny list is applied by the tools that read files; the toggle
/// itself lives with the rest of `[secrets]` because it is set once, globally.
static PROTECT_SENSITIVE_FILES: AtomicBool = AtomicBool::new(false);

/// Set or clear `filter_subprocess_env` (Go `SetFilterSubprocessEnv`).
pub fn set_filter_subprocess_env(enabled: bool) {
    FILTER_SUBPROCESS_ENV.store(enabled, Ordering::SeqCst);
}

/// Whether credential-like inherited variables are stripped from a child
/// environment (Go `FilterSubprocessEnv`). A caller that must launch a command
/// in an environment it cannot filter keeps execution local instead.
pub fn filter_subprocess_env() -> bool {
    FILTER_SUBPROCESS_ENV.load(Ordering::SeqCst)
}

/// Set or clear `protect_sensitive_files` (Go `SetProtectSensitiveFiles`).
pub fn set_protect_sensitive_files(enabled: bool) {
    PROTECT_SENSITIVE_FILES.store(enabled, Ordering::SeqCst);
}

/// Whether the name-pattern read deny list is active (Go
/// `ProtectSensitiveFiles`).
pub fn protect_sensitive_files() -> bool {
    PROTECT_SENSITIVE_FILES.load(Ordering::SeqCst)
}

/// Names whose values came from the credential store. A process-lifetime
/// union: two concurrent workspaces with different custom providers must not
/// make each other's saved keys visible to a tool.
fn credential_env_keys() -> &'static Mutex<Vec<String>> {
    static KEYS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    KEYS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Mark names as carrying credential-store values (Go
/// `RegisterCredentialEnvKeys`). Names are trimmed and upper-cased, so the
/// registry holds one spelling of each.
pub fn register_credential_env_keys(keys: &[String]) {
    let mut guard = credential_env_keys()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for key in keys {
        let name = credential_env_key(key);
        if !name.is_empty() && !guard.contains(&name) {
            guard.push(name);
        }
    }
}

/// Whether `key` was registered as a credential-store name (Go
/// `registeredCredentialEnvKey`).
pub fn registered_credential_env_key(key: &str) -> bool {
    let name = credential_env_key(key);
    let guard = credential_env_keys()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard.contains(&name)
}

fn credential_env_key(key: &str) -> String {
    key.trim().to_uppercase()
}

/// Whether an environment variable *name* is likely to carry credentials.
/// Judged from the name alone, so a child does not inherit a saved provider
/// secret merely because a value happened to look like one.
pub fn env_key_sensitive(key: &str) -> bool {
    let key = key.trim();
    !key.is_empty() && credential_key(key)
}

/// The environment items whose names the credential registry knows (Go
/// `filterRegisteredCredentialEnv` — the always-on half of `ProcessEnv`).
fn registered_credential_items(env: &[String]) -> Vec<String> {
    env.iter()
        .filter(|item| {
            let Some((key, _)) = item.split_once('=') else {
                return false;
            };
            !registered_credential_env_key(key)
        })
        .cloned()
        .collect()
}

/// Drop every `KEY=value` item whose name is credential-shaped or registered
/// (Go `FilterEnv`). An item with no separator carries no name to judge, so it
/// goes too rather than reaching a child unexamined.
pub fn filter_env(env: &[String]) -> Vec<String> {
    env.iter()
        .filter(|item| {
            let Some((key, _)) = item.split_once('=') else {
                return false;
            };
            !env_key_sensitive(key) && !registered_credential_env_key(key)
        })
        .cloned()
        .collect()
}

/// The environment for a shell or tool child, given the inherited vector (Go
/// `ProcessEnv`). Registered credential-store values are always removed;
/// credential-shaped inherited names are removed only under
/// `filter_subprocess_env`.
pub fn process_env_from(env: &[String]) -> Vec<String> {
    let base = if filter_subprocess_env() {
        filter_env(env)
    } else {
        registered_credential_items(env)
    };
    mark_agent_child(base)
}

/// `ProcessEnv` over the live process environment. Every child spawn, probes
/// included, passes an explicit environment built from this plus its own
/// additions: a nil environment would inherit everything unfiltered.
pub fn process_env() -> Vec<String> {
    process_env_from(&environ())
}

/// Marks every child the host starts for the agent (Go `AgentChildEnv`).
/// Commands that need a person at a terminal refuse when it is set. A child
/// can unset it, so this is friction against accidents and a pty trick, not a
/// boundary.
pub const AGENT_CHILD_ENV: &str = "REASONIX_AGENT_CHILD";

/// Remove any inherited marker and append exactly one (Go `markAgentChild`).
pub fn mark_agent_child(env: Vec<String>) -> Vec<String> {
    let marker = format!("{AGENT_CHILD_ENV}=1");
    let mut out: Vec<String> = Vec::with_capacity(env.len() + 1);
    for item in env {
        if item.split('=').next().unwrap_or_default() != AGENT_CHILD_ENV {
            out.push(item);
        }
    }
    out.push(marker);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::MutexGuard;

    fn guard() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Restores the toggle on drop, so a failing assertion cannot leave the
    /// process-wide filter state changed for the tests that follow.
    struct Filtering {
        was: bool,
    }

    impl Filtering {
        fn set(enabled: bool) -> Self {
            let was = filter_subprocess_env();
            set_filter_subprocess_env(enabled);
            Self { was }
        }
    }

    impl Drop for Filtering {
        fn drop(&mut self) {
            set_filter_subprocess_env(self.was);
        }
    }

    fn items(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| format!("{n}=value")).collect()
    }

    fn keys(env: &[String]) -> Vec<String> {
        env.iter()
            .map(|i| i.split('=').next().unwrap_or_default().to_owned())
            .collect()
    }

    #[test]
    fn filter_env_strips_credential_shaped_names() {
        let _g = guard();
        let env = items(&[
            "PATH",
            "HOME",
            "LANG",
            "API_KEY",
            "AUTHORIZATION",
            "SSH_AUTH_SOCK",
            "accessToken",
        ]);
        let kept = filter_env(&env);
        for name in ["PATH", "HOME", "LANG"] {
            assert!(
                keys(&kept).contains(&name.to_owned()),
                "{name} is operational"
            );
        }
        for name in ["API_KEY", "AUTHORIZATION", "SSH_AUTH_SOCK", "accessToken"] {
            assert!(
                !keys(&kept).contains(&name.to_owned()),
                "{name} may hold a key"
            );
        }
        assert!(!keys(&kept).contains(&"WAVE60_NO_SEPARATOR".to_owned()));
        let mut shapeless = env.clone();
        shapeless.push(String::from("WAVE60_NO_SEPARATOR"));
        assert!(
            !keys(&filter_env(&shapeless)).contains(&"WAVE60_NO_SEPARATOR".to_owned()),
            "an unnameable item is not handed to a child unexamined"
        );
    }

    #[test]
    fn the_registered_union_normalises_and_adds() {
        let _g = guard();
        let name = format!("WAVE60_RELAY_{}_VALUE", std::process::id());
        let env = items(&[&name]);
        assert!(
            !filter_env(&env).is_empty(),
            "an unregistered operational name is kept"
        );
        register_credential_env_keys(&[format!("  {}  ", name.to_lowercase())]);
        assert!(
            filter_env(&env).is_empty(),
            "registration alone takes it out of the child"
        );
        assert!(registered_credential_env_key(&name));
        assert!(
            registered_credential_env_key(&name.to_lowercase()),
            "the registry holds one spelling per name"
        );
        register_credential_env_keys(&[String::from("   "), String::new()]);
        assert!(!registered_credential_env_key(""));
        assert!(
            !registered_credential_env_key(&format!("WAVE60_BLANK_{}", std::process::id())),
            "a blank name registers nothing"
        );
    }

    #[test]
    fn a_store_value_leaves_the_child_even_when_filtering_is_off() {
        let _g = guard();
        let store = format!("WAVE60_STORED_{}_VALUE", std::process::id());
        let inherited = "GH_TOKEN";
        register_credential_env_keys(std::slice::from_ref(&store));
        let env = items(&[&store, inherited, "PATH"]);

        let _off = Filtering::set(false);
        let child = process_env_from(&env);
        let got = keys(&child);
        assert!(!got.contains(&store), "a store value never travels");
        assert!(
            got.contains(&inherited.to_owned()),
            "an inherited credential-like name survives by default"
        );
        drop(_off);

        let _on = Filtering::set(true);
        let got = keys(&process_env_from(&env));
        assert!(!got.contains(&store));
        assert!(
            !got.contains(&inherited.to_owned()),
            "the opt-in half strips the name too"
        );
        assert!(got.contains(&"PATH".to_owned()));
    }

    #[test]
    fn the_marker_is_appended_once_and_an_inherited_value_is_dropped() {
        let _g = guard();
        let env = vec![
            String::from("PATH=/usr/bin"),
            String::from("REASONIX_AGENT_CHILD=0"),
            String::from("LANG=C"),
        ];
        let out = mark_agent_child(env);
        let got = keys(&out);
        assert_eq!(
            got.iter().filter(|k| k.as_str() == AGENT_CHILD_ENV).count(),
            1,
            "one marker, whatever the parent had"
        );
        assert_eq!(out.last().unwrap(), "REASONIX_AGENT_CHILD=1");
        assert_eq!(
            got,
            vec![
                "PATH".to_owned(),
                "LANG".to_owned(),
                AGENT_CHILD_ENV.to_owned()
            ],
            "the rest keeps its order"
        );
        assert_eq!(mark_agent_child(Vec::new()), vec!["REASONIX_AGENT_CHILD=1"]);
    }

    #[test]
    fn the_process_view_marks_every_child_of_the_agent() {
        let _g = guard();
        let child = process_env();
        assert_eq!(
            child.last().map(String::as_str),
            Some("REASONIX_AGENT_CHILD=1")
        );
        assert_eq!(child, process_env_from(&environ()));
        for item in &child {
            let name = item.split('=').next().unwrap_or_default();
            assert!(
                !registered_credential_env_key(name),
                "{name} is a registered store value and may not travel"
            );
        }
    }

    #[test]
    fn the_secrets_toggles_default_closed_and_round_trip() {
        let _g = guard();
        let filtering = Filtering::set(true);
        assert!(filter_subprocess_env());
        drop(filtering);
        assert!(!filter_subprocess_env(), "the inherited default is off");

        let was = protect_sensitive_files();
        set_protect_sensitive_files(!was);
        assert_eq!(protect_sensitive_files(), !was);
        set_protect_sensitive_files(was);
        assert_eq!(protect_sensitive_files(), was);
    }

    #[test]
    fn sensitivity_is_a_property_of_the_name() {
        let _g = guard();
        for name in [
            "OPENAI_API_KEY",
            "X_ACCESS_TOKEN",
            "aws_secret_access_key",
            "Set-Cookie",
            "SessionID",
        ] {
            assert!(env_key_sensitive(name), "{name} marks a credential");
        }
        for name in ["PATH", "HOME", "TERM", "GOPATH", "", "   "] {
            assert!(!env_key_sensitive(name), "{name} does not");
        }
    }
}
