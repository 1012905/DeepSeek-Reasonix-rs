//! Network-path refusals by spelling and the resolved-path projection the
//! read tools share (network_scope.go + internal/base/fileutil netpath.go /
//! netscope.go / workspace.go ResolvedPath).

#![forbid(unsafe_code)]

use super::pathgo;
use crate::refusal::Refusal;

/// `workspace.network_path_outside_scope` — Windows connects to another
/// machine to resolve the name, so the refusal is made on the spelling,
/// before any lookup.
pub const CODE_NETWORK_PATH_OUTSIDE_SCOPE: &str = "workspace.network_path_outside_scope";

/// The host's path rule (network_scope.go `windowsPaths`).
pub fn host_is_windows() -> bool {
    cfg!(windows)
}

/// Go `fileutil.IsNetworkPath`: a Windows network or device path by spelling
/// alone — two leading separators or an NT `\??\` prefix, unless a drive
/// follows. Callers apply it where Windows rules hold.
pub fn is_network_path(path: &str) -> bool {
    if let Some(rest) = nt_namespace(path) {
        return !starts_with_drive(rest);
    }
    let b = path.as_bytes();
    if b.len() < 2 || !is_sep(b[0]) || !is_sep(b[1]) {
        return false;
    }
    let rest = &b[2..];
    if rest.len() >= 2 && (rest[0] == b'?' || rest[0] == b'.') && is_sep(rest[1]) {
        return !starts_with_drive_bytes(&rest[2..]);
    }
    true
}

fn nt_namespace(path: &str) -> Option<&str> {
    let b = path.as_bytes();
    if b.len() >= 4 && is_sep(b[0]) && b[1] == b'?' && b[2] == b'?' && is_sep(b[3]) {
        return Some(&path[4..]);
    }
    None
}

fn starts_with_drive(s: &str) -> bool {
    starts_with_drive_bytes(s.as_bytes())
}

fn starts_with_drive_bytes(s: &[u8]) -> bool {
    if s.len() < 2 || s[1] != b':' || !(s[0] | 0x20).is_ascii_lowercase() {
        return false;
    }
    s.len() == 2 || is_sep(s[2])
}

fn is_sep(b: u8) -> bool {
    b == b'\\' || b == b'/'
}

/// Go `fileutil.NetworkScopeOn`: a network path passes only below a root
/// that is itself a network path; the verdict is lexical, since resolving a
/// share is itself a connection. `None` on Windows-host paths means the
/// lexical check does not apply and everything passes.
pub fn network_scope_on(windows: bool, path: &str, roots: &[String]) -> Option<String> {
    if !windows {
        return None;
    }
    let mut path = String::from(path);
    if !is_network_path(&path) {
        let abs = abs_on_windows(&path)?;
        if !is_network_path(&abs) {
            return None;
        }
        path = abs;
    }
    if let Some(target) = network_parts(&path) {
        for root in roots {
            if !is_network_path(root) {
                continue;
            }
            if let Some(base) = network_parts(root)
                && base.len() <= target.len()
                && target[..base.len()] == base[..]
            {
                return None;
            }
        }
    }
    Some(path)
}

fn abs_on_windows(path: &str) -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    pathgo::abs_path(path).ok()
}

/// Go `networkParts`: `\\host\share\rest` into folded components, host
/// first, trailing dots/spaces dropped, `..` clamped at the share. A
/// spelling that cannot be placed under a share reports None.
fn network_parts(path: &str) -> Option<Vec<String>> {
    let mut p = path.replace('/', "\\");
    let lower_starts =
        |prefix: &str| p.len() >= prefix.len() && p[..prefix.len()].eq_ignore_ascii_case(prefix);
    let strip: Option<usize> = if lower_starts("\\\\?\\UNC\\") {
        Some("\\\\?\\UNC\\".len())
    } else if lower_starts("\\\\.\\UNC\\") {
        Some("\\\\.\\UNC\\".len())
    } else if lower_starts("\\??\\UNC\\") {
        Some("\\??\\UNC\\".len())
    } else if p.starts_with("\\\\") && !p.starts_with("\\\\\\") && !is_namespace_prefix(&p) {
        Some(2)
    } else {
        None
    };
    let strip = strip?;
    p = p[strip..].to_owned();
    let mut parts: Vec<String> = Vec::new();
    for c in p.split('\\') {
        match c {
            "" | "." => continue,
            ".." => {
                if parts.len() > 2 {
                    parts.pop();
                }
                continue;
            }
            _ => {}
        }
        let c = c.trim_end_matches(['.', ' ']);
        if c.is_empty() {
            return None;
        }
        parts.push(c.to_lowercase());
    }
    if parts.len() >= 2 { Some(parts) } else { None }
}

fn is_namespace_prefix(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() >= 4 && (b[2] == b'?' || b[2] == b'.') && b[3] == b'\\'
}

/// network_scope.go `refuseNetworkPath`: the one decision every file tool
/// asks before it resolves a model-supplied path.
pub fn refuse_network_path(target: &str, roots: &[&str]) -> Option<Refusal> {
    refuse_network_path_on(host_is_windows(), target, roots)
}

/// `refuseNetworkPath` with the path rules chosen by the caller, so a test
/// can hold the Windows reading on any platform (network_scope.go
/// replaceable `windowsPaths`).
pub fn refuse_network_path_on(windows: bool, target: &str, roots: &[&str]) -> Option<Refusal> {
    let all: Vec<String> = roots.iter().map(|s| String::from(*s)).collect();
    network_scope_on(windows, target, &all)?;
    Some(Refusal::code(
        CODE_NETWORK_PATH_OUTSIDE_SCOPE,
        format!(
            "refused: `{target}` is a network path, a file on another machine, outside this workspace. \
             It was refused by its spelling and never looked up; file tools reach a network path only \
             below a workspace folder that is itself on the network"
        ),
    ))
}

/// network_scope.go `networkRoots`: the configured spellings of the folders a
/// run works in, unresolved — resolving a root that names a share would
/// itself be a lookup.
pub fn network_roots(dir: &str, groups: &[&[String]]) -> Vec<String> {
    let mut roots = vec![String::from(dir)];
    for g in groups {
        roots.extend(g.iter().cloned());
    }
    roots
}

/// network_scope.go `networkSpellings`: roots already spelled as network
/// paths, kept unresolved for prefix comparison.
pub fn network_spellings(roots: &[String]) -> Vec<String> {
    roots
        .iter()
        .filter(|r| !r.is_empty() && host_is_windows() && is_network_path(r))
        .cloned()
        .collect()
}

/// workspace.go `resolveIn`: a tool path argument into a working directory.
/// Empty workDir passes through; a defaulted "." targets the workspace root;
/// an absolute path is honored verbatim.
pub fn resolve_in(work_dir: &str, p: &str) -> String {
    if work_dir.is_empty() {
        return String::from(p);
    }
    if p.is_empty() || p == "." {
        return String::from(work_dir);
    }
    if pathgo::is_abs(p) {
        return String::from(p);
    }
    pathgo::join(&[work_dir, p])
}

/// workspace.go `ResolvedPath`: the local path used for I/O plus the token
/// spelling for output. The token-alias resolver (workspace.go
/// PathResolver, §7.7) is consulted first when supplied; otherwise the plain
/// work-dir resolution the read tools perform today applies.
pub fn resolve_readable_path(work_dir: &str, path: &str) -> ResolvedPath {
    resolve_readable_path_resolving(work_dir, path, None)
}

/// `resolveReadablePath`: the resolver first, else `resolveIn` wrapped as a
/// non-external `ResolvedPath` (workspace.go `resolveReadablePath`).
pub fn resolve_readable_path_resolving(
    work_dir: &str,
    path: &str,
    resolver: Option<&super::resolver::PathResolver>,
) -> ResolvedPath {
    if let Some(resolver) = resolver
        && let Some(resolved) = resolver.resolve(path)
    {
        return resolved;
    }
    let p = resolve_in(work_dir, path);
    ResolvedPath {
        path: p.clone(),
        display_path: p.clone(),
        root: p,
        display_root: String::new(),
        external: false,
    }
}

/// A resolved read target (workspace.go `ResolvedPath`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedPath {
    pub path: String,
    pub display_path: String,
    pub root: String,
    pub display_root: String,
    pub external: bool,
}

impl ResolvedPath {
    /// Rewrites a local path under the root back to the token spelling; a
    /// raw path falls back when it escapes the root.
    pub fn display_for(&self, path: &str) -> String {
        if !self.external {
            return String::from(path);
        }
        match pathgo::rel(&self.root, path) {
            Ok(rel) if is_local(&rel) => {
                if rel == "." {
                    return self.display_root.clone();
                }
                format!("{}/{}", self.display_root, pathgo::to_slash(&rel))
            }
            _ => String::from(path),
        }
    }

    /// External error text never leaks the local root (workspace.go
    /// `ErrorText`).
    pub fn error_text(&self, err: &std::io::Error) -> String {
        let msg = err.to_string();
        if !self.external {
            return msg;
        }
        msg.replace(&self.root, &self.display_root)
    }

    /// network_scope.go `ResolvedPath.refuseNetwork`.
    pub fn refuse_network(&self, roots: &[String]) -> Option<Refusal> {
        if self.external {
            let mut all: Vec<String> = roots.to_vec();
            all.push(self.root.clone());
            refuse_network_path(
                &self.path,
                &all.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
            )
        } else {
            refuse_network_path(
                &self.path,
                &roots.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
            )
        }
    }
}

/// Go `filepath.IsLocal`: not empty, not rooted, no volume, no `..`
/// traversal.
pub fn is_local(path: &str) -> bool {
    if path.is_empty() || path == "." {
        return path == ".";
    }
    if pathgo::is_abs(path) {
        return false;
    }
    if pathgo::volume_name_len(path) > 0 {
        return false;
    }
    let sep = pathgo::separator();
    let has_sep = path
        .chars()
        .any(|c| c == sep || (cfg!(windows) && c == '/'));
    let mut rel = if has_sep {
        path.replace('\\', "/")
    } else {
        String::from(path)
    };
    if cfg!(windows) {
        rel = rel.replace('/', "\\");
    }
    let cleaned = pathgo::clean(&rel);
    if cleaned == ".." || cleaned.starts_with(&format!("..{sep}")) {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_path_spelling_verdicts() {
        assert!(is_network_path("\\\\host\\share\\file"));
        assert!(is_network_path("//host/share/file"));
        assert!(is_network_path("\\\\?\\UNC\\host\\share"));
        assert!(!is_network_path("\\\\?\\C:\\drive"));
        assert!(!is_network_path("C:\\x"));
        assert!(!is_network_path("relative\\path"));
    }

    #[test]
    fn resolve_in_defaults_and_absolutes() {
        let sep = pathgo::separator();
        assert_eq!(resolve_in("", "x"), "x");
        assert_eq!(resolve_in("w", "."), "w");
        assert_eq!(resolve_in("w", ""), "w");
        let abs = if cfg!(windows) { "C:\\a" } else { "/a" };
        assert_eq!(resolve_in("w", abs), abs);
        assert_eq!(resolve_in("w", "sub"), format!("w{sep}sub"));
    }

    #[test]
    fn network_scope_decisions_hold_the_windows_reading() {
        // netscope_test.go `TestNetworkScopeOn`: lexical verdict, network path
        // passes only below a root that is itself a network path.
        let local = [String::from(r"C:\work\proj")];
        let unc = [
            String::from(r"C:\work\proj"),
            String::from(r"\\fileserver\team\proj"),
        ];
        let cases: &[(&str, &[String], bool)] = &[
            (r"C:\work\proj\a.go", &local, true),
            (r"D:\other\a.go", &local, true),
            (r"src\a.go", &local, true),
            (r"C:", &local, true),
            (r"C:a.go", &local, true),
            (r"\\?\C:\work\proj\a.go", &local, true),
            (r"\\.\C:\work", &local, true),
            (r"\\evil\share\x", &local, false),
            (r"//evil/share/x", &local, false),
            (r"/\evil\share/x", &local, false),
            (r"///evil/share/x", &local, false),
            (r"\\?\UNC\evil\share\x", &local, false),
            (r"\\?\unc\evil\share\x", &local, false),
            (r"\??\UNC\evil\share\x", &local, false),
            (r"\\.\UNC\evil\share\x", &local, false),
            (r"\\.\pipe\x", &local, false),
            (r"\\?\GLOBALROOT\Device\x", &local, false),
            (r"\\LOCALHOST\C$\Windows\win.ini", &local, false),
            (r"\\127.0.0.1\C$", &local, false),
            (r"\\evil", &local, false),
            (r"\\evil.\share\x", &local, false),
            (r"\\evil\share\x", &[], false),
            (r"\\fileserver\team\proj\a.go", &unc, true),
            (r"\\fileserver\team\proj", &unc, true),
            (r"\\fileserver\team\proj\", &unc, true),
            (r"\\FILESERVER\Team\PROJ\A.go", &unc, true),
            (r"//fileserver/team/proj/a.go", &unc, true),
            (r"\\?\UNC\fileserver\team\proj\a.go", &unc, true),
            (r"\\fileserver\team\\proj\\a.go", &unc, true),
            (r"\\fileserver\team\proj\.\sub\..\a.go", &unc, true),
            (r"\\fileserver\team\proj.\a.go", &unc, true),
            (r"\\fileserver\team\proj \a.go", &unc, true),
            (r"\\fileserver\team\proj2\a.go", &unc, false),
            (r"\\fileserver\team", &unc, false),
            (r"\\fileserver\team\proj\..\other\a.go", &unc, false),
            (r"\\fileserver\team\proj\..\..\..\x", &unc, false),
            (r"\\evil\team\proj\a.go", &unc, false),
            (r"\\fileserver.evil\team\proj\a.go", &unc, false),
            (r"\\fileserver\team\proj\...\a.go", &unc, false),
            (r"\\\fileserver\team\proj\a.go", &unc, false),
            (r"\\fileserver\team\pro", &unc, false),
            (r"\\fileserver\team\proj\a.go", &local, false),
            (r"\\fileserver\x", &[String::from(r"\\fileserver")], false),
            (r"\\.\pipe\x", &[String::from(r"\\.\pipe")], false),
        ];
        for &(path, roots, allowed) in cases {
            let refused = network_scope_on(true, path, roots).is_some();
            assert_eq!(!refused, allowed, "{path}");
        }
    }

    #[test]
    fn network_rule_is_posix_only() {
        // netscope_test.go `TestNetworkScopeOnPosixIsNotAWindowsReading`: off
        // Windows `//x` is an ordinary local path and always passes.
        assert!(network_scope_on(false, "//evil/share/x", &[]).is_none());
        assert!(refuse_network_path_on(false, r"\\evil\share\x", &[]).is_none());
    }

    #[test]
    fn refused_network_path_carries_the_shared_code_and_message() {
        let r = refuse_network_path_on(true, r"\\evil\share\x", &[]).unwrap();
        assert_eq!(r.code, CODE_NETWORK_PATH_OUTSIDE_SCOPE);
        assert!(r.message.contains("network path"), "{}", r.message);
        assert!(r.message.contains("never looked up"), "{}", r.message);
    }

    #[test]
    fn display_for_projects_external_paths() {
        let sep = pathgo::separator();
        let rp = ResolvedPath {
            path: format!("C:{sep}physical{sep}sub"),
            display_path: String::new(),
            root: format!("C:{sep}physical"),
            display_root: String::from("token"),
            external: true,
        };
        assert_eq!(
            rp.display_for(&format!("C:{sep}physical{sep}sub{sep}f.txt")),
            "token/sub/f.txt"
        );
    }
}
