//! Capability-scope controller enumeration (Go `internal/session/control/
//! capability_scope.go` — `CapabilityScope`, `DescribeScope`, `DescribeScopes`,
//! `labelScopes`) plus the frontend's cross-root resolve guard (Go
//! `internal/frontend/serve/capability_scope.go:16-28`).
//!
//! Kernel seam only: a scope's *identity* — the `repo:`/`path:` key, the
//! worktree count, the checked-out branch, the override tally — is injected by
//! the caller. The filesystem half is reachable: [`identity_at`] runs the
//! git-identity walk in `reasonix_platform::worktree` and fills the key, the
//! repository flag, the tree count and the branch. The tally stays the caller's:
//! it is `reasonix_config::capability_activation::project_key`, and the session
//! arm of the direction graph (docs/adr/0001) omits `reasonix-config` — an
//! allow-list omission applied to every dependency section, dev included
//! (`xtask/src/deps.rs:294`), so not even a session test may link it. The
//! frontends that reach both (`serve`, `cli`) supply the count where they compose
//! the listing.

use crate::paths::root_name;

/// What one workspace root belongs to, as the owning crate resolves it (Go
/// `workspaceid.Info` projected onto the fields a scope listing needs, plus the
/// activation override count).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceIdentity {
    /// The durable storage key: `repo:` when the root sits in a Git repository,
    /// `path:` otherwise. Empty means the root resolved to nothing.
    pub key: String,
    /// The root shares its settings with other worktrees of one repository.
    pub repo: bool,
    /// Working trees sharing the repository, the main one included; 1 outside a
    /// repository.
    pub trees: usize,
    /// The checked-out branch, or `None` when detached, outside a repo, or
    /// unreadable.
    pub branch: Option<String>,
    /// What this project decided for itself rather than inheriting.
    pub overrides: usize,
}

/// One root's identity from the owning crate's filesystem walk (Go
/// `workspaceid.Describe`), the only field it cannot read being `overrides`, so
/// the caller states the activation count it resolved through `reasonix-config`.
pub fn identity_at(root: &str, overrides: usize) -> WorkspaceIdentity {
    let info = reasonix_platform::worktree::workspace_identity(root);
    WorkspaceIdentity {
        key: info.key,
        repo: info.repo,
        trees: info.trees,
        branch: info.branch,
        overrides,
    }
}

/// Names the project a capability listing belongs to (Go `CapabilityScope`).
/// A shell holds several projects at once, so every listing carries this to say
/// which folder it answers for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityScope {
    pub root: String,
    pub name: String,
    /// Disambiguates `name` against the other projects on offer; set only for a
    /// colliding name.
    pub label: Option<String>,
    pub key: String,
    pub repo: bool,
    pub trees: usize,
    pub branch: Option<String>,
    pub overrides: usize,
    pub current: bool,
}

/// Resolves one root's capability identity from the injected record (Go
/// `DescribeScope`), the display name derived here from the path alone.
pub fn describe_scope(root: &str, identity: WorkspaceIdentity) -> CapabilityScope {
    CapabilityScope {
        root: root.to_string(),
        name: root_name(root),
        label: None,
        key: identity.key,
        repo: identity.repo,
        trees: identity.trees,
        branch: identity.branch.filter(|b| !b.is_empty()),
        overrides: identity.overrides,
        current: false,
    }
}

/// The running workspace's own scope, always marked current (Go
/// `(*Controller).CapabilityScope`).
pub fn controller_scope(
    current: &str,
    resolve: impl Fn(&str) -> WorkspaceIdentity,
) -> CapabilityScope {
    let mut scope = describe_scope(current, resolve(current));
    scope.current = true;
    scope
}

/// Resolves every root a picker may offer: the running one first, then the
/// remembered folders, dropping blanks, unresolved roots, and folders that
/// resolve to one repository — nine worktrees are one project (Go
/// `DescribeScopes`). `resolve` supplies each root's identity from the crate
/// that owns it.
pub fn describe_scopes(
    known: &[String],
    current: &str,
    resolve: impl Fn(&str) -> WorkspaceIdentity,
) -> Vec<CapabilityScope> {
    let current = current.trim();
    let mut out: Vec<CapabilityScope> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for root in std::iter::once(current).chain(known.iter().map(|r| r.trim())) {
        if root.is_empty() {
            continue;
        }
        let mut scope = describe_scope(root, resolve(root));
        if scope.key.is_empty() || seen.contains(&scope.key) {
            continue;
        }
        seen.push(scope.key.clone());
        scope.current = root == current;
        out.push(scope);
    }
    label_scopes(&mut out);
    out
}

/// The project a capability request is about (Go serve `resolveRoot`): an empty
/// or matching ask names the running one; a root present in `scopes` names that
/// other project; anything else — a folder the shell has never opened — is
/// refused as `None`, because answering it would read or edit an arbitrary
/// directory's config.
pub fn resolve_root(
    asked: &str,
    current: &str,
    scopes: &[CapabilityScope],
) -> Option<(String, bool)> {
    let asked = asked.trim();
    if asked.is_empty() || asked == current {
        return Some((current.to_string(), false));
    }
    scopes
        .iter()
        .find(|scope| scope.root == asked)
        .map(|scope| (scope.root.clone(), true))
}

/// The shell's view of this project. Go writes `trees`, `label`, `branch` and
/// `current` with `omitempty`, so a count nothing read and a false flag leave
/// the wire rather than arriving as zero.
impl CapabilityScope {
    pub fn view(&self) -> reasonix_contract::capability::CapabilityScope {
        reasonix_contract::capability::CapabilityScope {
            root: self.root.clone(),
            name: self.name.clone(),
            label: self.label.clone(),
            key: self.key.clone(),
            repo: self.repo,
            trees: (self.trees > 0).then_some(self.trees as i64),
            branch: self.branch.clone(),
            overrides: self.overrides as i64,
            current: self.current.then_some(true),
        }
    }
}

/// The whole picker in the envelope `capabilityScopes()` reads.
pub fn scope_listing(
    scopes: &[CapabilityScope],
) -> reasonix_contract::capability::CapabilityScopeList {
    reasonix_contract::capability::CapabilityScopeList {
        scopes: scopes.iter().map(CapabilityScope::view).collect(),
    }
}

/// Gives each scope the shortest trailing path that tells it apart from the
/// others; unique names keep the bare name, only a collision pays for extra
/// segments (Go `labelScopes`).
fn label_scopes(scopes: &mut [CapabilityScope]) {
    let mut by_name: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, scope) in scopes.iter().enumerate() {
        match by_name.iter_mut().find(|(name, _)| *name == scope.name) {
            Some((_, group)) => group.push(i),
            None => by_name.push((scope.name.clone(), vec![i])),
        }
    }
    for (_, group) in by_name {
        if group.len() < 2 {
            continue;
        }
        let mut labels = vec![String::new(); group.len()];
        let mut depth = 2;
        loop {
            let mut whole = true;
            for (i, idx) in group.iter().enumerate() {
                labels[i] = tail_segments(&scopes[*idx].root, depth);
                whole = whole && labels[i] == to_slash(&scopes[*idx].root);
            }
            // Distinct, or every label already names the whole path and deeper
            // cannot change anything. Roots are deduplicated, so this ends.
            if !has_duplicate(&labels) || whole {
                break;
            }
            depth += 1;
        }
        for (i, idx) in group.iter().enumerate() {
            scopes[*idx].label = Some(labels[i].clone());
        }
    }
}

/// The last `depth` slash-separated segments of `path`, or the whole path when
/// it is no deeper (Go `tailSegments`).
fn tail_segments(path: &str, depth: usize) -> String {
    let slashed = to_slash(path);
    let parts: Vec<&str> = slashed.trim_matches('/').split('/').collect();
    if parts.len() <= depth {
        return slashed;
    }
    parts[parts.len() - depth..].join("/")
}

/// Go `filepath.ToSlash`: forward slashes on Windows, identity elsewhere.
fn to_slash(path: &str) -> String {
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.to_string()
    }
}

fn has_duplicate(values: &[String]) -> bool {
    let mut seen: Vec<&str> = Vec::with_capacity(values.len());
    for value in values {
        if seen.contains(&value.as_str()) {
            return true;
        }
        seen.push(value.as_str());
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::root_name;

    fn path_identity(root: &str) -> WorkspaceIdentity {
        WorkspaceIdentity {
            key: format!("path:{root}"),
            repo: false,
            trees: 1,
            branch: None,
            overrides: 0,
        }
    }

    // A session with no declared scopes answers only the running one, marked
    // current, named from its path.
    #[test]
    fn no_declared_scopes_yields_only_the_current_one() {
        let scopes = describe_scopes(&[], "/work/proj", path_identity);
        assert_eq!(scopes.len(), 1);
        assert_eq!(scopes[0].root, "/work/proj");
        assert!(scopes[0].current);
        assert_eq!(scopes[0].name, root_name("/work/proj"));
        assert_eq!(scopes[0].label, None);
    }

    // The running root first, remembered folders after, each not current.
    #[test]
    fn known_folders_follow_and_are_not_current() {
        let known = vec!["/work/a".to_string(), "/work/b".to_string()];
        let scopes = describe_scopes(&known, "/work/proj", path_identity);
        assert_eq!(scopes.len(), 3);
        assert_eq!(scopes[0].root, "/work/proj");
        assert!(scopes[0].current);
        assert!(!scopes[1].current);
        assert!(!scopes[2].current);
    }

    // A root the shell has never opened is refused, not answered for.
    #[test]
    fn cross_root_guard_refuses_an_unopened_root() {
        let known = vec!["/work/a".to_string(), "/work/b".to_string()];
        let scopes = describe_scopes(&known, "/work/proj", path_identity);
        assert_eq!(resolve_root("/etc/passwd", "/work/proj", &scopes), None);
    }

    // An empty ask names the running project, not another.
    #[test]
    fn resolve_guard_empty_ask_is_current() {
        let scopes = describe_scopes(&[], "/work/proj", path_identity);
        assert_eq!(
            resolve_root("   ", "/work/proj", &scopes),
            Some(("/work/proj".to_string(), false))
        );
    }

    // The running root asked explicitly is still the current one.
    #[test]
    fn resolve_guard_current_ask_is_not_other() {
        let scopes = describe_scopes(&[], "/work/proj", path_identity);
        assert_eq!(
            resolve_root("/work/proj", "/work/proj", &scopes),
            Some(("/work/proj".to_string(), false))
        );
    }

    // An opened folder resolves as another project.
    #[test]
    fn resolve_guard_known_root_is_other() {
        let known = vec!["/work/a".to_string()];
        let scopes = describe_scopes(&known, "/work/proj", path_identity);
        assert_eq!(
            resolve_root("/work/a", "/work/proj", &scopes),
            Some(("/work/a".to_string(), true))
        );
    }

    // Worktrees of one repository share a key and collapse to one entry, the
    // current one surviving the merge.
    #[test]
    fn worktrees_of_one_repository_collapse() {
        let shared = WorkspaceIdentity {
            key: "repo:abc123".to_string(),
            repo: true,
            trees: 2,
            branch: Some("main".to_string()),
            overrides: 0,
        };
        let known = vec!["/repo/wt".to_string()];
        let scopes = describe_scopes(&known, "/repo", |_| shared.clone());
        assert_eq!(scopes.len(), 1, "nine worktrees must list as one project");
        assert_eq!(scopes[0].root, "/repo");
        assert!(scopes[0].current);
    }

    // A missing or unreadable root still resolves to a path key outside any
    // repository, so it is offered (Go keeps it; only a blank ask drops).
    #[test]
    fn unresolved_root_is_offered_as_a_plain_folder() {
        let scopes = describe_scopes(&["/gone".to_string()], "/cur", path_identity);
        assert_eq!(scopes.len(), 2);
        let gone = scopes.iter().find(|s| s.root == "/gone").unwrap();
        assert!(!gone.repo);
        assert_eq!(gone.trees, 1);
        assert_eq!(gone.branch, None);
        assert_eq!(gone.overrides, 0);
        assert!(!gone.current);
    }

    // A root whose identity resolves to no key is dropped (the guard behind
    // Go's `scope.Key == ""` skip).
    #[test]
    fn an_unkeyed_root_is_dropped() {
        let scopes = describe_scopes(&["/void".to_string()], "/cur", |root| WorkspaceIdentity {
            key: if root == "/void" {
                String::new()
            } else {
                format!("path:{root}")
            },
            repo: false,
            trees: 1,
            branch: None,
            overrides: 0,
        });
        assert_eq!(scopes.len(), 1);
        assert_eq!(scopes[0].root, "/cur");
    }

    // Two folders named alike are the common case: only the collision pays for a
    // label, and only as many trailing segments as it takes to separate them.
    #[test]
    fn labels_only_what_collides() {
        let known = vec![
            "/base/work/api/frontend".to_string(),
            "/base/side/shop/frontend".to_string(),
            "/base/solo".to_string(),
        ];
        let scopes = describe_scopes(&known, "", path_identity);
        let by_root: Vec<(String, Option<String>)> = scopes
            .iter()
            .map(|s| (s.root.clone(), s.label.clone()))
            .collect();
        let label_of = |root: &str| {
            by_root
                .iter()
                .find(|(r, _)| r == root)
                .map(|(_, l)| l.clone())
        };
        assert_eq!(
            label_of("/base/solo"),
            Some(None),
            "unique name gets no label"
        );
        assert_eq!(
            label_of("/base/work/api/frontend"),
            Some(Some("api/frontend".to_string()))
        );
        assert_eq!(
            label_of("/base/side/shop/frontend"),
            Some(Some("shop/frontend".to_string()))
        );
    }

    // A collision that no tail short of the whole path separates still resolves.
    #[test]
    fn labels_fall_back_to_the_whole_path() {
        let known = vec!["x".to_string(), "/deep/x".to_string()];
        let scopes = describe_scopes(&known, "", path_identity);
        let mut labels: Vec<String> = scopes.iter().filter_map(|s| s.label.clone()).collect();
        labels.sort();
        assert_eq!(labels, vec!["/deep/x".to_string(), "x".to_string()]);
    }

    // The running scope alone, without a listing, carries the current flag and
    // its identity.
    #[test]
    fn controller_scope_marks_current() {
        let scope = controller_scope("/work/proj", path_identity);
        assert!(scope.current);
        assert_eq!(scope.root, "/work/proj");
        assert_eq!(scope.key, "path:/work/proj");
    }
}
