//! `PathResolver` (workspace.go §7.7, tools.md §7.7): maps session-authorized
//! token paths to local read-only roots. It is intentionally used only by read
//! tools; write tools continue to rely on write-root confinement and never
//! resolve these aliases.
//!
//! Parity target: `internal/tools/builtin/workspace.go` `PathResolver`,
//! `RegisterReadRoot`, `Resolve`, `TokensIn`, `normalizeReadToken`,
//! `cleanReadSubpath`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::RwLock;

use super::network::{ResolvedPath, is_local};
use super::pathgo;

/// Maps a registered token (and its local subpaths) onto a read-only local
/// root. The root set can be updated after the workspace tools are registered.
#[derive(Default)]
pub struct PathResolver {
    roots: RwLock<BTreeMap<String, String>>,
}

impl PathResolver {
    /// An empty resolver.
    pub fn new() -> Self {
        Self::default()
    }

    /// Authorizes `token` and all of its local subpaths to resolve under
    /// `root` for read-only tools in this session. A blank token or root is
    /// ignored.
    pub fn register_read_root(&self, token: &str, root: &str) {
        let token = normalize_read_token(token);
        let raw_root = root.trim();
        if token.is_empty() || raw_root.is_empty() {
            return;
        }
        let root = pathgo::clean(raw_root);
        if let Ok(mut roots) = self.roots.write() {
            roots.insert(token, root);
        }
    }

    /// Maps a submitted path or pattern to a local path when it begins with a
    /// registered token. `None` for ordinary workspace paths.
    pub fn resolve(&self, path: &str) -> Option<ResolvedPath> {
        let key = normalize_read_token(path);
        if key.is_empty() {
            return None;
        }
        let Ok(roots) = self.roots.read() else {
            return None;
        };
        if let Some(root) = roots.get(&key) {
            return Some(ResolvedPath {
                path: root.clone(),
                display_path: key.clone(),
                root: root.clone(),
                display_root: key.clone(),
                external: true,
            });
        }
        for (token, root) in roots.iter() {
            let prefix = format!("{token}/");
            let Some(rest) = key.strip_prefix(&prefix) else {
                continue;
            };
            let sub = clean_read_subpath(rest)?;
            let relative = if sub == "." {
                String::new()
            } else {
                sub.clone()
            };
            let joined = pathgo::join(&[root, &relative]);
            return Some(ResolvedPath {
                path: joined,
                display_path: format!("{token}/{sub}"),
                root: root.clone(),
                display_root: token.clone(),
                external: true,
            });
        }
        None
    }

    /// Names the registered tokens a command mentions. The registry is the
    /// authority: these keys were minted by the host, so finding one is
    /// recognition rather than a guess about what a word might mean. The
    /// result is sorted.
    pub fn tokens_in(&self, command: &str) -> Vec<String> {
        if command.is_empty() {
            return Vec::new();
        }
        let Ok(roots) = self.roots.read() else {
            return Vec::new();
        };
        let mut found: Vec<String> = roots
            .keys()
            .filter(|token| command.contains(token.as_str()))
            .cloned()
            .collect();
        found.sort();
        found
    }
}

/// `normalizeReadToken`: trim, strip a leading `@`, fold separators to `/`,
/// drop a trailing `/`.
fn normalize_read_token(token: &str) -> String {
    let trimmed = token.trim();
    let without_at = trimmed.strip_prefix('@').unwrap_or(trimmed);
    let slashed = pathgo::to_slash(without_at);
    slashed.trim_end_matches('/').to_owned()
}

/// `cleanReadSubpath`: strip a leading slash, `.` is allowed, `Clean`; a
/// non-local result (absolute, volume, or `..` traversal) is refused.
fn clean_read_subpath(sub: &str) -> Option<String> {
    let slashed = pathgo::to_slash(sub.trim());
    let stripped = stripped_leading_slash(&slashed);
    if stripped.is_empty() || stripped == "." {
        return Some(".".to_owned());
    }
    let cleaned = pathgo::clean(stripped);
    if cleaned == "." {
        return Some(".".to_owned());
    }
    if !is_local(&cleaned) {
        return None;
    }
    Some(pathgo::to_slash(&cleaned))
}

fn stripped_leading_slash(path: &str) -> &str {
    path.strip_prefix('/').unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sep() -> String {
        pathgo::separator().to_string()
    }

    #[test]
    fn exact_token_resolves_to_the_registered_root() {
        let resolver = PathResolver::new();
        let root = if cfg!(windows) {
            r"C:\work\proj"
        } else {
            "/work/proj"
        };
        resolver.register_read_root("@docs/", root);
        let rp = resolver.resolve("docs").expect("registered token resolves");
        assert!(rp.external);
        assert_eq!(rp.root, root);
        assert_eq!(rp.path, root);
        assert_eq!(rp.display_root, "docs");
        assert_eq!(rp.display_path, "docs");
    }

    #[test]
    fn token_subpath_joins_under_the_root_with_a_token_display_path() {
        let resolver = PathResolver::new();
        let root = if cfg!(windows) {
            r"C:\work\proj"
        } else {
            "/work/proj"
        };
        resolver.register_read_root("docs", root);
        let rp = resolver
            .resolve("docs/src/a.rs")
            .expect("token subpath resolves");
        assert_eq!(rp.root, root);
        assert_eq!(rp.display_root, "docs");
        assert_eq!(rp.display_path, "docs/src/a.rs");
        assert!(
            rp.path
                .ends_with(&format!("{sep}src{sep}a.rs", sep = sep()))
        );
    }

    #[test]
    fn traversal_outside_the_root_is_refused() {
        let resolver = PathResolver::new();
        let root = if cfg!(windows) {
            r"C:\work\proj"
        } else {
            "/work/proj"
        };
        resolver.register_read_root("docs", root);
        assert!(resolver.resolve("docs/../secret.txt").is_none());
        assert!(resolver.resolve("docs/../../etc/passwd").is_none());
    }

    #[test]
    fn ordinary_workspace_paths_do_not_resolve() {
        let resolver = PathResolver::new();
        resolver.register_read_root("docs", "/work/proj");
        assert!(resolver.resolve("src/a.rs").is_none());
        assert!(resolver.resolve("").is_none());
        assert!(PathResolver::new().resolve("docs/x.rs").is_none());
    }

    #[test]
    fn blank_token_or_root_is_ignored() {
        let resolver = PathResolver::new();
        resolver.register_read_root("", "/work/proj");
        resolver.register_read_root("docs", "   ");
        resolver.register_read_root("@", "/work/proj");
        assert!(resolver.resolve("docs").is_none());
        assert!(resolver.tokens_in("docs").is_empty());
    }

    #[test]
    fn tokens_in_names_only_registered_tokens_sorted() {
        let resolver = PathResolver::new();
        resolver.register_read_root("zeta", "/z");
        resolver.register_read_root("alpha", "/a");
        resolver.register_read_root("mid", "/m");
        assert_eq!(
            resolver.tokens_in("see alpha and zeta here"),
            vec!["alpha".to_owned(), "zeta".to_owned()]
        );
        assert!(resolver.tokens_in("").is_empty());
        assert!(resolver.tokens_in("nothing registered here").is_empty());
    }

    #[test]
    fn normalize_trims_at_prefix_slash_and_trailing_separator() {
        assert_eq!(normalize_read_token("  @docs/  "), "docs");
        assert_eq!(normalize_read_token("@docs/sub/"), "docs/sub");
        assert_eq!(
            normalize_read_token("docs\\sub"),
            if cfg!(windows) {
                "docs/sub"
            } else {
                "docs\\sub"
            }
        );
    }
}
