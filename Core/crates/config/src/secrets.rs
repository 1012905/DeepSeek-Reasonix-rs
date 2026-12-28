//! The `[secrets]` section (Go `SecretsConfig`): the credential-protection
//! toggles the read tools and the subprocess environment builders answer to.
//! Keys this slice does not carry yet decode through untouched, like every
//! other table.

use serde::Deserialize;

/// Go `SecretsConfig`, the carried toggles. Each is off by default and each is
/// armed once at boot, before any subprocess can spawn (Go build.go).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(default)]
pub struct SecretsSection {
    /// Strips credential-shaped names from a tool subprocess environment. Opt-in
    /// because stripping breaks `gh`, HTTPS `git push` and `npm publish`; a
    /// credential-store value is dropped either way.
    pub filter_subprocess_env: bool,
    /// Makes read/list/search tools treat credential paths (.env,
    /// .git-credentials, .netrc, *.pem/*.key/*.p12/*.pfx, ~/.ssh) as
    /// invisible.
    pub protect_sensitive_files: bool,
}
