//! The account token: the credential `REASONIX_ACCOUNT_TOKEN` in the user
//! credential store, `<Reasonix home>/.env` (token.go's `config.SetCredential`
//! / `config.ResolveCredential`), not a file of its own. The store publishes by
//! rename with mode 0600, so a reader sees the old file or the complete new one.
//!
//! Resolution is `REASONIX_ACCOUNT_TOKEN` first when it is set and non-empty,
//! then the stored line. The variable outranks the store because it is how a
//! host hands one process one credential for one run; nothing writes it back.

use std::path::PathBuf;

/// The credential store's file name under the Reasonix home.
pub const TOKEN_FILE_NAME: &str = ".env";
/// The credential key the device-flow session lives under.
pub const TOKEN_KEY: &str = "REASONIX_ACCOUNT_TOKEN";
/// The environment variable that overrides the stored token.
pub const TOKEN_ENV: &str = "REASONIX_ACCOUNT_TOKEN";

/// What one read found: the token when there is one, and why there is none
/// when the store exists but cannot be read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TokenSnapshot {
    pub token: String,
    pub problem: Option<String>,
}

/// The credential store and the environment override that outranks it.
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

    /// The effective token. A malformed store reads as signed out, the way a
    /// malformed `.env` reads as nothing, rather than blocking the command.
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
        let lines = match reasonix_config::read_credential_file_lines(&self.path) {
            Ok(lines) => lines,
            Err(err) => return self.unusable(format!("cannot be read: {err}")),
        };
        // Last assignment wins, and one bad line elsewhere in the shared store
        // does not hide a token another line spells correctly.
        let mut token = String::new();
        for line in lines.iter().rev() {
            if reasonix_config::credential_line_key(line).as_deref() != Some(TOKEN_KEY) {
                continue;
            }
            if let Ok(values) = reasonix_config::parse_dot_env(line)
                && let Some(value) = values.get(TOKEN_KEY)
            {
                token = value.trim().to_owned();
                break;
            }
        }
        TokenSnapshot {
            token,
            problem: None,
        }
    }

    /// Stores the token and answers where it landed (Go: `SetCredential`).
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
        let (path, _) = reasonix_config::set_credential(&self.path, TOKEN_KEY, token, None)
            .map_err(|err| format!("cannot write {}: {err}", self.path.display()))?;
        Ok(path.to_string_lossy().into_owned())
    }

    /// Removes the stored line and records its tombstone, so a stale value
    /// cannot come back through an older file. A missing store is signed out.
    pub fn clear(&self) -> Result<(), String> {
        if self.path.as_os_str().is_empty() {
            return Ok(());
        }
        reasonix_config::remove_credential_from_file(&self.path, TOKEN_KEY)
            .map_err(|err| format!("cannot clear {}: {err}", self.path.display()))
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

    fn read_file(path: &std::path::Path) -> String {
        std::fs::read_to_string(path).expect("store file")
    }

    #[test]
    fn a_missing_store_is_signed_out_with_nothing_to_report() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert_eq!(store(dir.path()).read(), TokenSnapshot::default());
    }

    #[test]
    fn a_written_token_reads_back_and_the_store_is_owner_only() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = store(dir.path());
        let written = store.write("  tok-123  ").expect("write");
        assert_eq!(written, store.path().to_string_lossy());
        assert!(
            read_file(store.path()).contains("REASONIX_ACCOUNT_TOKEN=tok-123"),
            "{}",
            read_file(store.path())
        );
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
            assert_eq!(
                mode, 0o600,
                "the credential store must not be group-readable"
            );
        }
        store.clear().expect("clear");
        assert_eq!(store.read(), TokenSnapshot::default());
        store.clear().expect("a second clear is already signed out");
    }

    #[test]
    fn another_credential_survives_the_token_write_and_clear() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = store(dir.path());
        std::fs::write(store.path(), "DEEPSEEK_API_KEY=sk-keep\n").expect("seed");
        store.write("tok-9").expect("write");
        let text = read_file(store.path());
        assert!(text.contains("DEEPSEEK_API_KEY=sk-keep"), "{text}");
        assert!(text.contains("REASONIX_ACCOUNT_TOKEN=tok-9"), "{text}");
        store.clear().expect("clear");
        let text = read_file(store.path());
        assert!(text.contains("DEEPSEEK_API_KEY=sk-keep"), "{text}");
        assert!(!text.contains("REASONIX_ACCOUNT_TOKEN=tok-9"), "{text}");
    }

    #[test]
    fn an_empty_token_is_refused_before_anything_is_written() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = store(dir.path());
        assert!(store.write("   ").is_err());
        assert!(!store.path().exists());
    }

    #[test]
    fn the_environment_override_outranks_the_store() {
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
    fn a_corrupt_store_reads_as_signed_out_not_a_token() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = store(dir.path());
        std::fs::write(store.path(), "not=a\n<not dotenv\n").expect("seed");
        assert_eq!(store.read(), TokenSnapshot::default());

        std::fs::write(store.path(), "REASONIX_ACCOUNT_TOKEN=\n").expect("seed");
        assert_eq!(store.read(), TokenSnapshot::default());
    }

    #[test]
    fn a_store_without_a_home_cannot_write_and_does_not_pretend_to_clear() {
        let store = TokenStore::with_env(PathBuf::new(), None);
        assert!(store.write("tok").is_err());
        assert_eq!(store.read(), TokenSnapshot::default());
        assert_eq!(store.clear(), Ok(()));
    }
}
