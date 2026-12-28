//! The subprocess environment the bash tool builds (parity targets:
//! `bash_shellenv.go`'s env fold, `shellrun/loginenv.go`'s SetEnvValue /
//! envKeyEqual). The `internal/base/secrets/redact.go` env half it folds onto
//! — ProcessEnv, FilterEnv, the credential registry, the agent-child marker —
//! is `reasonix_core::secrets`, re-exported so one boot arm reaches every child
//! builder; what this module authors is the shell-env fold. The login-shell
//! PATH probe is POSIX-only host machinery and lands with the shellrun slice.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

// The toggle and the registry live in core so one arm at boot reaches every
// child builder; a second copy here could stay un-armed. The setter stays
// core-only: the boot seam is the only writer of the flag.
pub use reasonix_core::secrets::{
    AGENT_CHILD_ENV, env_key_sensitive, filter_env, filter_subprocess_env, process_env,
    register_credential_env_keys,
};

/// The environment every shell command runs in. Windows returns the process
/// env unchanged; the login-shell PATH merge is the shellrun slice's
/// machine and rides in later.
pub fn command_env() -> Vec<String> {
    process_env()
}

/// Renders the configured `[tools.shell]` env as sorted KEY=value pairs.
/// Sorted so identical config yields identical environment bytes; a key
/// that cannot appear in an environment entry is dropped rather than
/// mangled.
pub fn shell_env_overrides(env: &BTreeMap<String, String>) -> Vec<String> {
    let mut keys: Vec<&String> = env
        .keys()
        .filter(|k| !k.is_empty() && !k.contains(['=', '\0']))
        .collect();
    keys.sort();
    keys.iter().map(|k| format!("{k}={}", env[*k])).collect()
}

/// The key identity the env fold uses. It is a seam so a test can stand in
/// for Windows, whose environment block is case-insensitive.
pub fn env_key_equal(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// Folds the configured shell env under the host-owned session variables,
/// which win, so a preset value cannot displace TMPDIR. A session key also
/// displaces a preset one differing only in case: the child sees one entry.
pub fn shell_env_map(
    shell_env: &BTreeMap<String, String>,
    session_temp: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    if shell_env.is_empty() {
        return session_temp.clone();
    }
    let mut merged = shell_env.clone();
    for (k, v) in session_temp {
        let displaced: Vec<String> = merged
            .keys()
            .filter(|existing| *existing != k && env_key_equal(existing, k))
            .cloned()
            .collect();
        for existing in displaced {
            merged.remove(&existing);
        }
        merged.insert(k.clone(), v.clone());
    }
    merged
}

/// Applies KEY=value overrides over env, replacing any spelling of a key
/// exactly once (Go `SetEnvValue` via `applyEnvOverrides`).
pub fn apply_env_overrides(mut env: Vec<String>, overrides: &[String]) -> Vec<String> {
    for kv in overrides {
        let Some((key, value)) = kv.split_once('=') else {
            continue;
        };
        if key.is_empty() {
            continue;
        }
        env = set_env_value(env, key, value);
    }
    env
}

/// Replaces every entry of `key` with one `key=value`, appended when absent.
pub fn set_env_value(env: Vec<String>, key: &str, value: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(env.len() + 1);
    let mut replaced = false;
    for kv in env {
        let Some((k, _)) = kv.split_once('=') else {
            out.push(kv);
            continue;
        };
        if env_key_equal(k, key) {
            if !replaced {
                out.push(format!("{key}={value}"));
                replaced = true;
            }
            continue;
        }
        out.push(kv);
    }
    if !replaced {
        out.push(format!("{key}={value}"));
    }
    out
}

/// The value of `key` as the child will see it: the last matching entry.
pub fn env_value(env: &[String], key: &str) -> Option<String> {
    env.iter()
        .rev()
        .find(|entry| {
            entry
                .split_once('=')
                .is_some_and(|(k, _)| env_key_equal(k, key))
        })
        .and_then(|entry| entry.split_once('=').map(|(_, v)| v.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_env_overrides_sorts_and_drops_invalid_keys() {
        let mut env = BTreeMap::new();
        env.insert(String::from("B"), String::from("2"));
        env.insert(String::from("A"), String::from("1"));
        env.insert(String::from("BAD=KEY"), String::from("x"));
        env.insert(String::new(), String::from("y"));
        let got = shell_env_overrides(&env);
        assert_eq!(got, vec![String::from("A=1"), String::from("B=2")]);
    }

    // Go TestShellEnvMapFoldsKeysCaseInsensitivelyOnWindows: a Windows
    // environment block is case-insensitive, so the session's TMPDIR must
    // displace a preset tmpdir rather than leave two entries the child
    // cannot keep.
    #[test]
    fn shell_env_map_folds_keys_case_insensitively_on_windows() {
        let mut shell = BTreeMap::new();
        shell.insert(String::from("tmpdir"), String::from("/preset"));
        shell.insert(String::from("CI"), String::from("1"));
        let mut session = BTreeMap::new();
        session.insert(String::from("TMPDIR"), String::from("/session"));
        let got = shell_env_map(&shell, &session);
        if cfg!(windows) {
            assert_eq!(got.len(), 2, "the preset casing must not survive: {got:?}");
            assert!(!got.contains_key("tmpdir"));
        } else {
            assert_eq!(got.len(), 3, "case-sensitive identity keeps both casings");
            assert_eq!(got.get("tmpdir").map(String::as_str), Some("/preset"));
        }
        assert_eq!(got.get("TMPDIR").map(String::as_str), Some("/session"));
        assert_eq!(got.get("CI").map(String::as_str), Some("1"));
    }

    #[test]
    fn apply_env_overrides_replaces_one_spelling() {
        let env = vec![String::from("A=1"), String::from("PATH=/usr/bin")];
        let got = apply_env_overrides(
            env,
            &[
                String::from("A=2"),
                String::from("TMPDIR=/t"),
                String::from("BROKEN"),
            ],
        );
        assert!(got.contains(&String::from("A=2")));
        assert!(got.contains(&String::from("TMPDIR=/t")));
        assert!(got.contains(&String::from("PATH=/usr/bin")));
        assert!(!got.contains(&String::from("A=1")));
        assert_eq!(got.len(), 3, "a KEY=value without = adds nothing: {got:?}");
    }

    #[test]
    fn set_env_value_replaces_any_spelling_once() {
        let env = vec![
            String::from("PATH=/a"),
            String::from("OTHER=1"),
            String::from("path=/b"),
        ];
        let got = set_env_value(env, "PATH", "/c");
        let mut want = vec![String::from("PATH=/c"), String::from("OTHER=1")];
        // Only Windows folds case: there `path=/b` is the same key and is
        // replaced; POSIX keeps both spellings as distinct variables.
        if !cfg!(windows) {
            want.push(String::from("path=/b"));
        }
        assert_eq!(got, want);
    }

    #[test]
    fn process_env_marks_the_agent_child() {
        let env = command_env();
        let marker = format!("{AGENT_CHILD_ENV}=1");
        assert!(
            env.contains(&marker),
            "the marker rides every subprocess env"
        );
        assert_eq!(
            env.iter()
                .filter(|kv| kv.starts_with(&format!("{AGENT_CHILD_ENV}=")))
                .count(),
            1,
            "one marker entry only"
        );
    }

    #[test]
    fn filter_env_drops_credential_named_entries() {
        let env = vec![
            String::from("HOME=/home/u"),
            String::from("AWS_SECRET_ACCESS_KEY=abcd"),
            String::from("PWD=/work"),
        ];
        let got = filter_env(&env);
        assert!(got.contains(&String::from("HOME=/home/u")));
        assert!(got.contains(&String::from("PWD=/work")));
        assert!(!got.contains(&String::from("AWS_SECRET_ACCESS_KEY=abcd")));
    }

    // The tool's env is built through the core seam, so the boot arm reaches
    // `command_env` and `platform::git::env::git_env` from one flag; the
    // armed-state round trip is pinned across both consumers in
    // `serve/tests/secrets_arm_effect.rs`.
    #[test]
    fn the_tool_env_is_the_core_process_view() {
        assert_eq!(command_env(), process_env());
    }
}
