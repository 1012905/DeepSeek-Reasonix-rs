//! The account token file: `<Reasonix home>/account.json`, published by rename
//! with mode 0600 so a reader sees the old token or the complete new one, never
//! a torn write.
//!
//! Resolution is `REASONIX_ACCOUNT_TOKEN` first when it is set and non-empty,
//! then the file. The variable outranks the file because it is how a host hands
//! one process one credential for one run; nothing here writes it back.

use std::io;
use std::path::PathBuf;

/// The token file the CLI stores a device-flow session in.
pub const TOKEN_FILE_NAME: &str = "account.json";
/// The environment variable that overrides the stored token.
pub const TOKEN_ENV: &str = "REASONIX_ACCOUNT_TOKEN";

/// What one read found: the token when there is one, and why there is none
/// when the file exists but holds nothing usable.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TokenSnapshot {
    pub token: String,
    pub problem: Option<String>,
}

/// The token file and the environment override that outranks it.
#[derive(Debug, Clone)]
pub struct TokenStore {
    path: PathBuf,
    env: Option<String>,
}

impl TokenStore {
    /// The store the process runs with.
    pub fn new(path: PathBuf) -> Self {
        Self::with_env(path, std::env::var(TOKEN_ENV).ok())
    }

    /// The store pinned to an explicit override; tests inject instead of
    /// mutating the process environment.
    pub fn with_env(path: PathBuf, env: Option<String>) -> Self {
        Self { path, env }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// The effective token, or why the stored one cannot be used.
    pub fn read(&self) -> TokenSnapshot {
        if let Some(token) = self
            .env
            .as_deref()
            .map(str::trim)
            .filter(|token| !token.is_empty())
        {
            return TokenSnapshot {
                token: token.to_owned(),
                problem: None,
            };
        }
        if self.path.as_os_str().is_empty() {
            return TokenSnapshot::default();
        }
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return TokenSnapshot::default(),
            Err(err) => return self.unusable(format!("cannot be read: {err}")),
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            return self.unusable("is not a token file".to_owned());
        };
        let token = value
            .get("token")
            .and_then(|token| token.as_str())
            .unwrap_or_default()
            .trim()
            .to_owned();
        if token.is_empty() {
            return self.unusable("holds no token".to_owned());
        }
        TokenSnapshot {
            token,
            problem: None,
        }
    }

    /// Writes the token and answers where it landed.
    pub fn write(&self, token: &str) -> Result<String, String> {
        let token = token.trim();
        if token.is_empty() {
            return Err(
                "the identity service approved a sign-in without a session token".to_owned(),
            );
        }
        if self.path.as_os_str().is_empty() {
            return Err(
                "no Reasonix home is resolved, so the token has nowhere to live".to_owned(),
            );
        }
        if let Some(parent) = self.path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            reasonix_core::fileutil::mkdir_all_mode(parent, 0o700)
                .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
        }
        let mut data = serde_json::to_vec_pretty(&serde_json::json!({ "token": token }))
            .map_err(|err| format!("cannot encode the token file: {err}"))?;
        data.push(b'\n');
        reasonix_core::fileutil::atomic_write_file_strict(&self.path, &data, 0o600)
            .map_err(|err| format!("cannot write {}: {err}", self.path.display()))?;
        Ok(self.path.to_string_lossy().into_owned())
    }

    /// Removes the stored token. A missing file is already signed out.
    pub fn clear(&self) -> Result<(), String> {
        if self.path.as_os_str().is_empty() {
            return Ok(());
        }
        reasonix_core::fileutil::remove(&self.path)
            .map_err(|err| format!("cannot remove {}: {err}", self.path.display()))
    }

    fn unusable(&self, detail: String) -> TokenSnapshot {
        TokenSnapshot {
            token: String::new(),
            problem: Some(format!(
                "the stored session at {} {detail}",
                self.path.display()
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(dir: &std::path::Path) -> TokenStore {
        TokenStore::with_env(dir.join(TOKEN_FILE_NAME), None)
    }

    #[test]
    fn a_missing_file_is_signed_out_with_nothing_to_report() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert_eq!(store(dir.path()).read(), TokenSnapshot::default());
    }

    #[test]
    fn a_written_token_reads_back_and_the_file_is_owner_only() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = store(dir.path());
        let written = store.write("  tok-123  ").expect("write");
        assert_eq!(written, store.path().to_string_lossy());
        assert_eq!(
            store.read(),
            TokenSnapshot {
                token: "tok-123".to_owned(),
                problem: None
            }
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(store.path())
                .expect("stat")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "the token file must not be group-readable");
        }
        store.clear().expect("clear");
        assert_eq!(store.read(), TokenSnapshot::default());
        store.clear().expect("a second clear is already signed out");
    }

    #[test]
    fn an_empty_token_is_refused_before_anything_is_written() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = store(dir.path());
        assert!(store.write("   ").is_err());
        assert!(!store.path().exists());
    }

    #[test]
    fn the_environment_override_outranks_the_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = store(dir.path());
        store.write("from-file").expect("write");
        let pinned = TokenStore::with_env(store.path().to_path_buf(), Some("from-env".to_owned()));
        assert_eq!(pinned.read().token, "from-env");
        assert_eq!(pinned.read().problem, None);
        let blank = TokenStore::with_env(store.path().to_path_buf(), Some("  ".to_owned()));
        assert_eq!(blank.read().token, "from-file");
    }

    #[test]
    fn a_corrupt_file_reads_as_a_problem_not_a_token() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = store(dir.path());
        std::fs::write(store.path(), "{not json").expect("seed");
        let snapshot = store.read();
        assert_eq!(snapshot.token, "");
        let problem = snapshot.problem.expect("a problem is reported");
        assert!(problem.contains("is not a token file"), "{problem}");
        assert!(problem.contains("account.json"), "{problem}");

        std::fs::write(store.path(), "{\"token\":\"\"}").expect("seed");
        let snapshot = store.read();
        assert_eq!(snapshot.token, "");
        assert!(
            snapshot
                .problem
                .expect("problem")
                .contains("holds no token"),
            "an empty token is not a session"
        );
    }

    #[test]
    fn a_store_without_a_home_cannot_write_and_does_not_pretend_to_clear() {
        let store = TokenStore::with_env(PathBuf::new(), None);
        assert!(store.write("tok").is_err());
        assert_eq!(store.read(), TokenSnapshot::default());
        assert_eq!(store.clear(), Ok(()));
    }
}
