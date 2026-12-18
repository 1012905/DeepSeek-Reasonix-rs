//! Name resolution, deny-root containment, and the home spelling both the
//! fingerprint and the renderer read (paths.md §10.4).
//!
//! Parity target: `internal/platform/environment/probe.go`.

use std::path::{Component, Path, PathBuf};

use crate::path_clean::clean_lexical;
use crate::probe::{PROBE_PATH_SEPARATOR, ProbeHost};

/// Expands a leading `~/` only; a bare `~` and any other path stay as written
/// (Go `expandHome`).
pub(crate) fn expand_home(path: &str, host: &ProbeHost) -> String {
    let path = path.trim();
    if path.is_empty() || path == "~" || !path.starts_with("~/") {
        return path.to_owned();
    }
    let Some(home) = home_dir(host) else {
        return path.to_owned();
    };
    joined(Path::new(home), &path[2..])
}

/// `~` substitution plus the slash spelling a reader sees (Go `redactHome`).
pub(crate) fn redact_home(path: &str, host: &ProbeHost) -> String {
    let path = expand_home(path, host);
    if path.is_empty() {
        return String::new();
    }
    let clean = clean_lexical(Path::new(&path));
    let Some(home) = home_dir(host) else {
        return to_slash(&clean);
    };
    let home = clean_lexical(Path::new(home));
    if clean == home {
        return "~".to_owned();
    }
    match clean.strip_prefix(&home) {
        Ok(rest) if !rest.as_os_str().is_empty() => to_slash(&Path::new("~").join(rest)),
        _ => to_slash(&clean),
    }
}

/// Joins in the spelling this platform writes, with `..` and repeated
/// separators resolved (Go `filepath.Join`).
fn joined(base: &Path, rest: &str) -> String {
    let clean = clean_lexical(&base.join(rest));
    to_platform(&clean.display().to_string())
}

#[cfg(windows)]
fn to_platform(path: &str) -> String {
    path.replace('/', "\\")
}

#[cfg(not(windows))]
fn to_platform(path: &str) -> String {
    path.to_owned()
}

fn to_slash(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// The variable the reference's `os.UserHomeDir` reads on this platform, and
/// nothing when it is empty.
fn home_dir(host: &ProbeHost) -> Option<&str> {
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    host.env_var(key).filter(|value| !value.is_empty())
}

/// Absolute and cleaned; a blank path answers None (Go `absClean`).
pub(crate) fn abs_clean(path: &str) -> Option<PathBuf> {
    if path.trim().is_empty() {
        return None;
    }
    let absolute = std::path::absolute(Path::new(path)).ok();
    Some(clean_lexical(
        absolute.as_deref().unwrap_or(Path::new(path)),
    ))
}

/// Regular file and nothing else (Go `fileExecutable`).
pub(crate) fn file_executable(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

/// What `exec.LookPath` accepts under a name: POSIX additionally demands an
/// executable bit, which the override path does not.
#[cfg(unix)]
fn executable_candidate(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable_candidate(path: &str) -> bool {
    file_executable(path)
}

/// Whether `path` is `root` or below it, compared by location after both sides
/// are absolute-cleaned (Go `fileutil.AtOrUnder`).
fn at_or_under(path: &Path, root: &Path) -> bool {
    let path_parts = path.components().collect::<Vec<_>>();
    let root_parts = root.components().collect::<Vec<_>>();
    if root_parts.len() > path_parts.len() {
        return false;
    }
    path_parts[..root_parts.len()]
        .iter()
        .zip(root_parts)
        .all(|(a, b)| same_component(a, &b))
}

/// Windows path identity ignores letter case; POSIX does not.
fn same_component(a: &Component<'_>, b: &Component<'_>) -> bool {
    let (a, b) = (a.as_os_str(), b.as_os_str());
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

/// Trimmed, home-expanded, absolute, deduped, sorted (Go `normalizedDenyRoots`).
pub(crate) fn normalized_deny_roots(roots: &[String], host: &ProbeHost) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::with_capacity(roots.len());
    for root in roots {
        let root = root.trim();
        if root.is_empty() {
            continue;
        }
        let Some(abs) = abs_clean(&expand_home(root, host)) else {
            continue;
        };
        if !out.contains(&abs) {
            out.push(abs);
        }
    }
    out.sort();
    out
}

/// The resolved binary lies inside a root this workspace refuses.
pub(crate) fn blocked_executable(path: &str, deny_roots: &[String], host: &ProbeHost) -> bool {
    let Some(abs) = abs_clean(path) else {
        return false;
    };
    normalized_deny_roots(deny_roots, host)
        .iter()
        .any(|root| at_or_under(&abs, root))
}

/// Resolves a command name the way `exec.LookPath` does (paths.md §10.4).
pub(crate) fn look_path(name: &str, host: &ProbeHost) -> Option<String> {
    let dirs: Vec<&str> = if name.contains('/') || name.contains('\\') {
        vec![""]
    } else if let Some(path) = host.env_var("PATH").filter(|path| !path.is_empty()) {
        path.split(PROBE_PATH_SEPARATOR).collect()
    } else {
        Vec::new()
    };

    for dir in dirs {
        let base = if dir.is_empty() {
            PathBuf::from(name)
        } else {
            Path::new(dir).join(name)
        };
        let spellings = candidate_spellings(&base, host);
        for candidate in spellings {
            if executable_candidate(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// The bare name, then the name with each executable extension on Windows
/// (Go's `lookPath` tries both forms; POSIX has only the first).
fn candidate_spellings(base: &Path, host: &ProbeHost) -> Vec<String> {
    let bare = base.display().to_string();
    #[cfg(not(windows))]
    {
        let _ = host;
        vec![bare]
    }
    #[cfg(windows)]
    {
        let mut out = vec![bare.clone()];
        let ext = base
            .file_name()
            .map(|name| {
                Path::new(name)
                    .extension()
                    .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        if ACCEPTED_EXTS.contains(&ext.as_str()) {
            return out;
        }
        for suffix in executable_exts(host) {
            out.push(format!("{bare}{suffix}"));
        }
        out.dedup();
        out
    }
}

#[cfg(windows)]
const ACCEPTED_EXTS: [&str; 4] = [".com", ".exe", ".bat", ".cmd"];

/// PATHEXT, plus the four the reference accepts when it declares no more.
#[cfg(windows)]
fn executable_exts(host: &ProbeHost) -> Vec<String> {
    let mut exts: Vec<String> = host
        .env_var("PATHEXT")
        .unwrap_or("")
        .split(';')
        .filter(|ext| !ext.is_empty())
        .map(normalize_ext)
        .collect();
    for fallback in ACCEPTED_EXTS {
        if !exts.iter().any(|ext| ext == fallback) {
            exts.push(fallback.to_owned());
        }
    }
    exts
}

#[cfg(windows)]
fn normalize_ext(ext: &str) -> String {
    let ext = ext.to_ascii_lowercase();
    if ext.starts_with('.') {
        ext
    } else {
        format!(".{ext}")
    }
}
