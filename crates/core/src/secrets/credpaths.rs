//! Credential and sensitive path deny lists (reference:
//! internal/base/secrets/credpaths.go).
//!
//! Both spellings of the user home are matched, resolved and raw: a deny
//! check that only knows the resolved one fails open for a caller that did
//! not resolve symlinks, and a check that fails open reads as protection.
//! Deny-side comparisons fold case where the filesystem does, because a
//! case variant reaches the same bytes.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::filepath::{self, base, clean, dir, join, rel};

/// Inverted so the zero value protects: an unwired caller stays confined and
/// only an explicit opt-out opens the files (Go `disableCredentialProtection`).
static DISABLE_CREDENTIAL_PROTECTION: AtomicBool = AtomicBool::new(false);

/// `[secrets] protect_credential_files` (Go `SetProtectCredentialFiles`).
pub fn set_protect_credential_files(enabled: bool) {
    DISABLE_CREDENTIAL_PROTECTION.store(!enabled, Ordering::SeqCst);
}

/// Whether credential files are denied to readers (Go `ProtectCredentialFiles`).
pub fn protect_credential_files() -> bool {
    !DISABLE_CREDENTIAL_PROTECTION.load(Ordering::SeqCst)
}

/// The `~/.ssh` entries carrying no private key material. Judged by exception
/// because keys take user-chosen names, so an `id_*` list would miss them.
pub const SSH_PUBLIC_NAMES: [&str; 6] = [
    "config",
    "known_hosts",
    "known_hosts.old",
    "authorized_keys",
    "environment",
    "rc",
];

/// The credential stores named by exactly one path each. Files mixing secrets
/// with settings (`~/.npmrc`, gh `hosts.yml`) are deliberately absent: denying
/// them breaks the tool that owns them.
const CREDENTIAL_EXACT_LEAVES: [[&str; 3]; 8] = [
    [".aws", "credentials", ""],
    [".pypirc", "", ""],
    [".netrc", "", ""],
    ["_netrc", "", ""],
    [".git-credentials", "", ""],
    [".config", "gcloud", "application_default_credentials.json"],
    [".config", "gcloud", "credentials.db"],
    [".config", "gcloud", "access_tokens.db"],
];

/// Both spellings of the home the credential lists are anchored to (Go
/// `homeCandidates`), plus the raw one the existing-file snapshot walks.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CredentialRoots {
    /// `os.UserHomeDir` before any link resolution; empty when undefined.
    raw: String,
    /// The raw home with symlinks evaluated, falling back to raw.
    resolved: String,
}

impl CredentialRoots {
    /// The process home, resolved once per distinct raw value (Go reads
    /// `os.UserHomeDir` and caches `EvalSymlinks` against it).
    pub fn process() -> Self {
        let raw = process_home();
        Self::from_raw(&raw)
    }

    /// Roots for an injected home, so an isolated instance anchors the deny
    /// lists somewhere other than the process user.
    pub fn from_raw(raw: &str) -> Self {
        if raw.is_empty() {
            return Self::default();
        }
        Self {
            raw: raw.to_owned(),
            resolved: resolve_links(raw),
        }
    }

    /// Roots from two already-known spellings: the injected seam for an
    /// isolated instance, and the pair a caller with its own resolution uses.
    pub fn new(resolved: &str, raw: &str) -> Self {
        Self {
            raw: raw.to_owned(),
            resolved: resolved.to_owned(),
        }
    }

    /// Every home spelling a deny check must match (Go `homeCandidates`): the
    /// resolved home first, and the raw one added only when it differs.
    pub fn candidates(&self) -> Vec<String> {
        if self.resolved.is_empty() {
            return Vec::new();
        }
        if self.raw.is_empty() || self.raw == self.resolved {
            return vec![self.resolved.clone()];
        }
        vec![self.resolved.clone(), self.raw.clone()]
    }
}

/// Go `os.UserHomeDir`: `%USERPROFILE%` on Windows, `$HOME` elsewhere, and an
/// empty value is an error rather than a usable home.
fn process_home() -> String {
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var(key).unwrap_or_default()
}

/// Go `filepath.EvalSymlinks`, keeping the raw spelling when resolution fails.
/// An extended-path prefix is stripped, because a `\\?\` home would join into
/// deny-list entries no OS sandbox recognises.
fn resolve_links(raw: &str) -> String {
    match std::fs::canonicalize(raw) {
        Ok(p) => strip_extended_prefix(&p.to_string_lossy()),
        Err(_) => raw.to_owned(),
    }
}

fn strip_extended_prefix(path: &str) -> String {
    // A `\\?\` root is the Win32 file namespace, not a distinct location: the
    // UNC spelling survives as `\\host\share`, a drive as `C:\`.
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    for prefix in [r"\\?\", r"\\.\", r"\??\"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            return rest.to_owned();
        }
    }
    path.to_owned()
}

/// Whether `abs` names a credential file (Go `CredentialReadPath`): a private
/// key under `~/.ssh`, or one of the exact credential stores.
pub fn credential_read_path(roots: &CredentialRoots, abs: &str) -> bool {
    if !protect_credential_files() {
        return false;
    }
    let cleaned = clean(abs);
    let fold = fold_paths();
    for home in roots.candidates() {
        if within_ssh_dir(&home, &cleaned, fold) {
            let name = base(&cleaned).to_lowercase();
            return !SSH_PUBLIC_NAMES.contains(&name.as_str()) && !name.ends_with(".pub");
        }
        if credential_exact_paths(&home)
            .iter()
            .any(|p| paths_equal(&cleaned, p, fold))
        {
            return true;
        }
    }
    false
}

/// The credential files that exist right now (Go `CredentialFilePaths`), for an
/// OS sandbox deny list that takes paths rather than predicates. A snapshot: a
/// key written later is denied to a child only from the next build, though
/// `credential_read_path` still hides it from the read tools.
pub fn credential_file_paths(roots: &CredentialRoots) -> Vec<String> {
    if !protect_credential_files() {
        return Vec::new();
    }
    if roots.raw.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let ssh_dir = join(&[&roots.raw, ".ssh"]);
    let mut keys = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&ssh_dir) {
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let lowered = name.to_lowercase();
            if SSH_PUBLIC_NAMES.contains(&lowered.as_str()) || lowered.ends_with(".pub") {
                continue;
            }
            keys.push(name);
        }
        // Go's os.ReadDir returns names sorted; the snapshot is what an OS
        // sandbox profile is written from, so it stays order-independent here.
        keys.sort();
        out.extend(keys.iter().map(|name| join(&[&ssh_dir, name])));
    }
    for p in credential_exact_paths(&roots.raw) {
        if is_regular_file(&p) {
            out.push(p);
        }
    }
    out
}

/// The directories holding credential files (Go `CredentialDirs`): `~/.ssh`,
/// `~/.gnupg`, and the parent of every exact path. A folder that is one of
/// these, sits inside one, or contains one gives its holder a write path to
/// the keys.
pub fn credential_dirs(roots: &CredentialRoots) -> Vec<String> {
    if roots.resolved.is_empty() {
        return Vec::new();
    }
    let mut out = vec![
        join(&[&roots.resolved, ".ssh"]),
        join(&[&roots.resolved, ".gnupg"]),
    ];
    for p in credential_exact_paths(&roots.resolved) {
        let parent = dir(&p);
        if parent != roots.resolved && !out.contains(&parent) {
            out.push(parent);
        }
    }
    out
}

/// The home directories the sensitive-file half hides (Go
/// `SensitiveHomeDirs`): `~/.ssh`, from the resolved home.
pub fn sensitive_home_dirs(roots: &CredentialRoots) -> Vec<String> {
    if roots.resolved.is_empty() {
        return Vec::new();
    }
    vec![join(&[&roots.resolved, ".ssh"])]
}

/// Every path this boundary denies readers, in the form an OS sandbox takes
/// (Go `ForbiddenReadPaths`). `broad` adds the directories
/// `[secrets] protect_sensitive_files` covers; that list's name-pattern half
/// cannot come along, because only an anchored path can be masked or denied.
pub fn forbidden_read_paths(roots: &CredentialRoots, broad: bool) -> Vec<String> {
    let mut out = credential_file_paths(roots);
    if broad {
        out.extend(sensitive_home_dirs(roots));
    }
    out
}

/// Whether a base name marks a file as holding secrets wherever it sits (Go
/// `SensitiveFileName`): dotenv files and credential stores, private key and
/// certificate containers, and the default SSH identity files.
pub fn sensitive_file_name(name: &str) -> bool {
    let name = name.to_lowercase();
    if matches!(
        name.as_str(),
        ".env" | ".git-credentials" | ".netrc" | "id_rsa" | "id_dsa" | "id_ecdsa" | "id_ed25519"
    ) {
        return true;
    }
    if let Some(rest) = name.strip_prefix(".env.") {
        return rest != "example" && rest != "sample" && rest != "template";
    }
    [".pem", ".key", ".p12", ".pfx"]
        .iter()
        .any(|ext| name.ends_with(ext))
}

fn credential_exact_paths(home: &str) -> Vec<String> {
    CREDENTIAL_EXACT_LEAVES
        .iter()
        .map(|leaf| join(&[home, leaf[0], leaf[1], leaf[2]]))
        .collect()
}

fn within_ssh_dir(home: &str, cleaned: &str, fold: bool) -> bool {
    let ssh = join(&[home, ".ssh"]);
    let (ssh, cleaned) = if fold {
        (ssh.to_lowercase(), cleaned.to_lowercase())
    } else {
        (ssh, cleaned.to_owned())
    };
    match rel(&ssh, &cleaned) {
        // "." is the directory itself and is not a file it holds; a `..` lead
        // means the path escaped the directory.
        Ok(r) => r != "." && r != ".." && !r.starts_with(&format!("..{}", filepath::separator())),
        Err(_) => false,
    }
}

/// Whether deny-side path checks fold case (Go `foldPaths`): NTFS and APFS
/// resolve a case variant to the same bytes, so a case-respecting deny would
/// be bypassable by spelling.
pub fn fold_paths() -> bool {
    cfg!(windows) || cfg!(target_os = "macos")
}

fn paths_equal(a: &str, b: &str, fold: bool) -> bool {
    if fold {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn is_regular_file(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    /// The protection toggle is a process global, so the tests that read or
    /// move it run one at a time.
    fn guard() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn home() -> String {
        if cfg!(windows) {
            String::from(r"C:\Users\tester")
        } else {
            String::from("/home/tester")
        }
    }

    fn under(base: &str, parts: &[&str]) -> String {
        let mut all = vec![base];
        all.extend_from_slice(parts);
        join(&all)
    }

    #[test]
    fn the_ssh_dir_is_denied_by_rule() {
        let _g = guard();
        let roots = CredentialRoots::new(&home(), &home());
        for private in ["id_rsa", "id_ed25519", "work_github", "deploy_key"] {
            assert!(
                credential_read_path(&roots, &under(&home(), &[".ssh", private])),
                "{private} may hold a key"
            );
        }
        for public in SSH_PUBLIC_NAMES {
            assert!(
                !credential_read_path(&roots, &under(&home(), &[".ssh", public])),
                "{public} holds no key material"
            );
        }
        assert!(!credential_read_path(
            &roots,
            &under(&home(), &[".ssh", "work_github.pub"])
        ));
        assert!(
            credential_read_path(&roots, &under(&home(), &[".ssh", "agents", "deploy_key"])),
            "a key nested inside the ssh dir is still under it"
        );
        assert!(
            !credential_read_path(&roots, &under(&home(), &[".ssh"])),
            "the directory itself is not a credential file"
        );
        assert!(
            !credential_read_path(&roots, &under(&home(), &[".ssh_backup", "id_rsa"])),
            "a sibling directory is not the ssh dir"
        );
    }

    #[test]
    fn every_exact_credential_path_is_denied() {
        let _g = guard();
        let roots = CredentialRoots::new(&home(), &home());
        let exact: [&[&str]; 8] = [
            &[".aws", "credentials"],
            &[".pypirc"],
            &[".netrc"],
            &["_netrc"],
            &[".git-credentials"],
            &[".config", "gcloud", "application_default_credentials.json"],
            &[".config", "gcloud", "credentials.db"],
            &[".config", "gcloud", "access_tokens.db"],
        ];
        for leaf in exact {
            assert!(
                credential_read_path(&roots, &under(&home(), leaf)),
                "{} is a credential store",
                leaf.join("/")
            );
        }
        let near_miss: [&[&str]; 3] = [
            &[".aws", "config"],
            &[".config", "gcloud", "config"],
            &[".aws", "credentials", "extra"],
        ];
        for leaf in near_miss {
            assert!(
                !credential_read_path(&roots, &under(&home(), leaf)),
                "{} is not on the exact list",
                leaf.join("/")
            );
        }
    }

    /// Segments joined without cleaning, so a `..` spelling reaches the
    /// predicate the way a caller's unnormalized path would.
    fn raw(parts: &[&str]) -> String {
        parts.join(&filepath::separator().to_string())
    }

    #[test]
    fn a_path_reached_through_dotdot_is_still_denied() {
        let _g = guard();
        let roots = CredentialRoots::new(&home(), &home());
        let h = home();
        let store = raw(&[&h, ".aws", "sub", "..", "credentials"]);
        assert!(credential_read_path(&roots, &store));
        let key = raw(&[&h, ".ssh", "nested", "..", "deploy_key"]);
        assert!(credential_read_path(&roots, &key));
        let escape = raw(&[&h, ".ssh", "..", ".ssh_backup", "id_rsa"]);
        assert!(!credential_read_path(&roots, &escape));
        let sibling = raw(&[&h, ".aws", "..", ".aws", "credentials"]);
        assert!(credential_read_path(&roots, &sibling));
    }

    #[test]
    fn both_home_spellings_are_matched() {
        let _g = guard();
        let resolved = if cfg!(windows) {
            r"C:\Users\real"
        } else {
            "/Users/real"
        };
        let raw = if cfg!(windows) {
            r"C:\Users\link"
        } else {
            "/Users/link"
        };
        let roots = CredentialRoots::new(resolved, raw);
        assert_eq!(
            roots.candidates(),
            vec![resolved.to_owned(), raw.to_owned()]
        );
        assert!(credential_read_path(&roots, &under(raw, &[".netrc"])));
        assert!(credential_read_path(&roots, &under(resolved, &[".netrc"])));
        assert!(credential_read_path(
            &roots,
            &under(raw, &[".ssh", "id_ed25519"])
        ));
        assert_eq!(
            CredentialRoots::new(resolved, resolved).candidates(),
            vec![resolved.to_owned()],
            "one spelling when the two agree"
        );
        assert!(
            CredentialRoots::new("", "").candidates().is_empty(),
            "an undefined home anchors no path"
        );
        let elsewhere = if cfg!(windows) {
            r"C:\Elsewhere"
        } else {
            "/Elsewhere"
        };
        assert!(!credential_read_path(
            &roots,
            &under(elsewhere, &[".netrc"])
        ));
    }

    #[test]
    fn the_snapshot_lists_only_files_that_exist() {
        let _g = guard();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().to_string_lossy().into_owned();
        let ssh = under(&home, &[".ssh"]);
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::create_dir_all(under(&home, &[".aws"])).unwrap();
        for leaf in ["work_key", "config", "id_ed25519.pub", "known_hosts"] {
            std::fs::write(under(&ssh, &[leaf]), b"x").unwrap();
        }
        std::fs::create_dir_all(under(&ssh, &["agents"])).unwrap();
        let netrc = under(&home, &[".netrc"]);
        std::fs::write(&netrc, b"machine x").unwrap();

        let roots = CredentialRoots::new(&home, &home);
        let mut expected = vec![under(&ssh, &["work_key"]), netrc.clone()];
        expected.sort();
        let mut snapshot = credential_file_paths(&roots);
        snapshot.sort();
        assert_eq!(snapshot, expected, "the keys that exist, and only those");

        std::fs::remove_file(&netrc).unwrap();
        assert!(
            !credential_file_paths(&roots).contains(&netrc),
            "a removed store leaves the snapshot"
        );
        assert!(
            credential_read_path(&roots, &netrc),
            "the predicate still hides a path that no longer exists"
        );
    }

    /// Restores the toggle on drop so a failing assertion cannot leave the
    /// process-wide protection state open for the tests that follow.
    struct Protection {
        was: bool,
    }

    impl Protection {
        fn set(enabled: bool) -> Self {
            let was = protect_credential_files();
            set_protect_credential_files(enabled);
            Self { was }
        }
    }

    impl Drop for Protection {
        fn drop(&mut self) {
            set_protect_credential_files(self.was);
        }
    }

    #[test]
    fn the_credential_toggle_opens_the_files() {
        let _g = guard();
        let roots = CredentialRoots::new(&home(), &home());
        assert!(protect_credential_files(), "the default protects");
        assert!(credential_read_path(&roots, &under(&home(), &[".netrc"])));
        let _off = Protection::set(false);
        assert!(!protect_credential_files());
        assert!(!credential_read_path(&roots, &under(&home(), &[".netrc"])));
        assert!(credential_file_paths(&roots).is_empty());
        assert!(forbidden_read_paths(&roots, false).is_empty());
        // Go gates only the store half: the directory list the broad form adds
        // comes from SensitiveHomeDirs, which the toggle does not reach.
        assert_eq!(
            forbidden_read_paths(&roots, true),
            vec![under(&home(), &[".ssh"])]
        );
        drop(_off);
        assert!(protect_credential_files(), "the value is restored");
        assert!(credential_read_path(&roots, &under(&home(), &[".netrc"])));
    }

    #[test]
    fn sensitive_names_are_marked_and_examples_are_not() {
        let _g = guard();
        for marked in [
            ".env",
            ".ENV",
            ".git-credentials",
            ".netrc",
            "id_rsa",
            "id_dsa",
            "id_ecdsa",
            "id_ed25519",
            ".env.production",
            ".env.local",
            "server.pem",
            "tls.key",
            "bundle.p12",
            "cert.pfx",
            "server.PEM",
        ] {
            assert!(sensitive_file_name(marked), "{marked} marks a secret");
        }
        for clear in [
            ".env.example",
            ".env.sample",
            ".env.template",
            ".environment",
            "main.go",
            "keymap.txt",
            "keys",
            "public.pem.asc",
        ] {
            assert!(!sensitive_file_name(clear), "{clear} is not a secret");
        }
    }

    #[test]
    fn credential_dirs_name_the_key_holders() {
        let _g = guard();
        let roots = CredentialRoots::new(&home(), &home());
        assert_eq!(
            credential_dirs(&roots),
            vec![
                under(&home(), &[".ssh"]),
                under(&home(), &[".gnupg"]),
                under(&home(), &[".aws"]),
                under(&home(), &[".config", "gcloud"]),
            ],
            "ssh, gnupg, and each exact store's parent, deduped"
        );
        assert!(
            !credential_dirs(&roots).contains(&home()),
            "a home-level leaf file gives no folder its keys"
        );
        assert!(credential_dirs(&CredentialRoots::new("", "")).is_empty());
    }

    #[test]
    fn sensitive_home_dirs_names_only_the_ssh_dir() {
        let _g = guard();
        let roots = CredentialRoots::new(&home(), &home());
        assert_eq!(sensitive_home_dirs(&roots), vec![under(&home(), &[".ssh"])]);
        assert!(sensitive_home_dirs(&CredentialRoots::new("", "")).is_empty());
    }

    #[test]
    fn forbidden_read_paths_widens_only_by_directories() {
        let _g = guard();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().to_string_lossy().into_owned();
        let ssh = under(&home, &[".ssh"]);
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::write(under(&ssh, &["id_rsa"]), b"k").unwrap();
        let env_file = under(&home, &[".env"]);
        std::fs::write(&env_file, b"S=x").unwrap();
        let roots = CredentialRoots::new(&home, &home);

        let narrow = forbidden_read_paths(&roots, false);
        let broad = forbidden_read_paths(&roots, true);
        assert_eq!(narrow, vec![under(&ssh, &["id_rsa"])]);
        assert_eq!(broad.len(), narrow.len() + 1);
        for p in &narrow {
            assert!(broad.contains(p), "broad keeps every anchored path");
        }
        assert!(broad.contains(&ssh));
        assert!(sensitive_file_name(&base(&env_file)));
        assert!(
            !broad.contains(&env_file) && !narrow.contains(&env_file),
            "a name-pattern match never joins an anchored deny list"
        );
    }
}
