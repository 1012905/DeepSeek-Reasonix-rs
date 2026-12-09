use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use cap_std::ambient_authority;
use cap_std::fs::Dir;
use reasonix_core::fileencoding::decode_to_utf8;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const DOCUMENT_NAMES: [&str; 3] = ["REASONIX.md", "AGENTS.md", "CLAUDE.md"];
pub const LOCAL_DOCUMENT_NAMES: [&str; 3] =
    ["REASONIX.local.md", "AGENTS.local.md", "CLAUDE.local.md"];
pub const MAX_IMPORT_DEPTH: usize = 5;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    User,
    Ancestor,
    #[default]
    Project,
    Local,
}

impl Scope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Ancestor => "ancestor",
            Self::Project => "project",
            Self::Local => "local",
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Import {
    pub path: PathBuf,
    pub source_path: PathBuf,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Document {
    pub path: PathBuf,
    pub scope: Scope,
    pub directory: PathBuf,
    pub body: String,
    pub imports: Vec<Import>,
    pub depth: i32,
    pub order: usize,
    pub unverified: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticCode {
    TargetOutsideWorkspace,
    DocumentSymlinkEscape,
    ImportOutsideSource,
    ImportSymlinkEscape,
    ImportUnreadable,
    ImportCycle,
}

impl DiagnosticCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TargetOutsideWorkspace => "target_outside_workspace",
            Self::DocumentSymlinkEscape => "document_symlink_escape",
            Self::ImportOutsideSource => "import_outside_source",
            Self::ImportSymlinkEscape => "import_symlink_escape",
            Self::ImportUnreadable => "import_unreadable",
            Self::ImportCycle => "import_cycle",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub code: DiagnosticCode,
    pub path: PathBuf,
    pub source_path: PathBuf,
    pub line: usize,
    pub message: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Resolution {
    pub documents: Vec<Document>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, Default)]
pub struct ResolveOptions {
    pub workspace_root: PathBuf,
    pub target_dir: PathBuf,
    pub user_dir: PathBuf,
}

struct Candidate {
    document: Document,
    priority: i32,
}

struct CandidatePlacement {
    scope: Scope,
    depth: i32,
    priority: i32,
}

struct ImportState<'a> {
    active: HashSet<PathBuf>,
    expanded: &'a mut HashSet<PathBuf>,
}

struct ReadOutcome {
    body: Option<String>,
    identity: PathBuf,
    escape: bool,
}

pub fn resolve(options: ResolveOptions) -> Resolution {
    let mut target = absolute_path(&options.target_dir);
    if target.as_os_str().is_empty() {
        target = absolute_path(Path::new("."));
    }
    let mut root = absolute_path(&options.workspace_root);
    if root.as_os_str().is_empty() {
        root = nearest_git_root(&target).unwrap_or_else(|| target.clone());
    }
    let mut result = Resolution::default();
    if relative_within(&target, &root).is_none() {
        result.diagnostics.push(Diagnostic {
            code: DiagnosticCode::TargetOutsideWorkspace,
            path: target.clone(),
            source_path: PathBuf::new(),
            line: 0,
            message: format!(
                "instruction target {:?} is outside workspace {:?}",
                target, root
            ),
        });
        target = root.clone();
    }

    let mut candidates = Vec::new();
    let mut expanded = HashSet::new();
    let user_dir = absolute_path(&options.user_dir);
    if !user_dir.as_os_str().is_empty() {
        let boundaries = user_instruction_import_roots(&user_dir);
        candidates.extend(append_dir(
            &user_dir,
            &user_dir,
            &boundaries,
            &DOCUMENT_NAMES,
            CandidatePlacement {
                scope: Scope::User,
                depth: -1,
                priority: 0,
            },
            &mut result.diagnostics,
            &mut expanded,
        ));
    }
    for (depth, directory) in directory_chain(&root, &target).into_iter().enumerate() {
        let scope = if depth == 0 {
            Scope::Project
        } else {
            Scope::Ancestor
        };
        candidates.extend(append_dir(
            &directory,
            &root,
            &[root.clone()],
            &DOCUMENT_NAMES,
            CandidatePlacement {
                scope,
                depth: depth as i32,
                priority: 10 + depth as i32 * 2,
            },
            &mut result.diagnostics,
            &mut expanded,
        ));
        candidates.extend(append_dir(
            &directory,
            &root,
            &[root.clone()],
            &LOCAL_DOCUMENT_NAMES,
            CandidatePlacement {
                scope: Scope::Local,
                depth: depth as i32,
                priority: 11 + depth as i32 * 2,
            },
            &mut result.diagnostics,
            &mut expanded,
        ));
    }

    let mut winner_by_body: HashMap<[u8; 32], usize> = HashMap::new();
    for (index, candidate) in candidates.iter().enumerate() {
        let digest: [u8; 32] = Sha256::digest(candidate.document.body.as_bytes()).into();
        match winner_by_body.get(&digest) {
            Some(previous) if candidates[*previous].priority >= candidate.priority => {}
            _ => {
                winner_by_body.insert(digest, index);
            }
        }
    }
    for (index, candidate) in candidates.iter().enumerate() {
        let digest: [u8; 32] = Sha256::digest(candidate.document.body.as_bytes()).into();
        if winner_by_body[&digest] != index {
            continue;
        }
        let mut document = candidate.document.clone();
        document.order = result.documents.len();
        result.documents.push(document);
    }
    result
}

fn append_dir(
    directory: &Path,
    boundary: &Path,
    import_boundaries: &[PathBuf],
    names: &[&str],
    placement: CandidatePlacement,
    diagnostics: &mut Vec<Diagnostic>,
    shared_expanded: &mut HashSet<PathBuf>,
) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    for name in names {
        let path = directory.join(name);
        let outcome = read_confined_document(&path, boundary);
        if outcome.escape {
            diagnostics.push(Diagnostic {
                code: DiagnosticCode::DocumentSymlinkEscape,
                path: path.clone(),
                source_path: PathBuf::new(),
                line: 0,
                message: format!(
                    "rejected instruction document {:?} outside boundary {:?}",
                    path, boundary
                ),
            });
            continue;
        }
        let Some(body) = outcome.body else {
            continue;
        };
        let mut imports = Vec::new();
        let mut state = ImportState {
            active: HashSet::from([outcome.identity.clone()]),
            expanded: shared_expanded,
        };
        let body = resolve_imports(
            &body,
            &path,
            import_boundaries,
            0,
            &mut state,
            &mut imports,
            diagnostics,
        );
        drop(state);
        shared_expanded.insert(outcome.identity);
        candidates.push(Candidate {
            document: Document {
                path,
                scope: placement.scope,
                directory: directory.to_path_buf(),
                body,
                imports,
                depth: placement.depth,
                order: 0,
                unverified: false,
            },
            priority: placement.priority,
        });
    }
    candidates
}

fn resolve_imports(
    body: &str,
    source_path: &Path,
    boundaries: &[PathBuf],
    depth: usize,
    state: &mut ImportState,
    imports: &mut Vec<Import>,
    diagnostics: &mut Vec<Diagnostic>,
) -> String {
    if depth >= MAX_IMPORT_DEPTH {
        return body.to_owned();
    }
    let mut lines = body.split('\n').map(str::to_owned).collect::<Vec<_>>();
    for (index, line) in lines.iter_mut().enumerate() {
        let Some(target) = parse_import_target(line) else {
            continue;
        };
        let Some((resolved, boundary)) = confined_import_path(&target, source_path, boundaries)
        else {
            let code = import_path_error(&target, source_path, boundaries);
            diagnostics.push(Diagnostic {
                code,
                path: PathBuf::from(&target),
                source_path: source_path.to_path_buf(),
                line: index + 1,
                message: format!(
                    "rejected instruction import {:?} from {:?}",
                    target, source_path
                ),
            });
            line.push_str(&format!("  <!-- rejected: {} -->", code.as_str()));
            continue;
        };
        let outcome = read_confined_document(&resolved, &boundary);
        if outcome.escape {
            diagnostics.push(Diagnostic {
                code: DiagnosticCode::ImportSymlinkEscape,
                path: resolved.clone(),
                source_path: source_path.to_path_buf(),
                line: index + 1,
                message: format!(
                    "rejected instruction import {:?} from {:?}",
                    resolved, source_path
                ),
            });
            line.push_str("  <!-- rejected: import_symlink_escape -->");
            continue;
        }
        let Some(imported) = outcome.body else {
            diagnostics.push(Diagnostic {
                code: DiagnosticCode::ImportUnreadable,
                path: resolved.clone(),
                source_path: source_path.to_path_buf(),
                line: index + 1,
                message: format!("instruction import {:?} could not be read", resolved),
            });
            continue;
        };
        if state.active.contains(&outcome.identity) {
            diagnostics.push(Diagnostic {
                code: DiagnosticCode::ImportCycle,
                path: resolved.clone(),
                source_path: source_path.to_path_buf(),
                line: index + 1,
                message: format!(
                    "instruction import cycle from {:?} to {:?}",
                    source_path, resolved
                ),
            });
            line.push_str("  <!-- skipped: import cycle -->");
            continue;
        }
        if state.expanded.contains(&outcome.identity) {
            line.push_str("  <!-- skipped: already loaded above -->");
            continue;
        }
        state.active.insert(outcome.identity.clone());
        let expanded = resolve_imports(
            &imported,
            &resolved,
            boundaries,
            depth + 1,
            state,
            imports,
            diagnostics,
        );
        state.active.remove(&outcome.identity);
        state.expanded.insert(outcome.identity);
        imports.push(Import {
            path: resolved.clone(),
            source_path: source_path.to_path_buf(),
        });
        let relative = relative_within(&resolved, &boundary).unwrap_or_else(|| PathBuf::from("."));
        let relative = if boundaries
            .first()
            .is_some_and(|first| !paths_equal(first, &absolute_path(&boundary)))
        {
            boundary.file_name().map_or_else(
                || relative.clone(),
                |name| PathBuf::from(name).join(&relative),
            )
        } else {
            relative
        };
        let label = html_escape(&relative.to_string_lossy().replace('\\', "/"));
        *line = format!(
            "<instruction-import path=\"{}\">\n{}\n</instruction-import>",
            label, expanded
        );
    }
    lines.join("\n")
}

fn import_path_error(target: &str, source_path: &Path, boundaries: &[PathBuf]) -> DiagnosticCode {
    let source_dir = source_path.parent().unwrap_or_else(|| Path::new("."));
    let Some((path, boundary)) = import_target_path(target, source_dir) else {
        return DiagnosticCode::ImportOutsideSource;
    };
    if import_boundary_for_path(&path, boundaries).is_none() {
        return DiagnosticCode::ImportOutsideSource;
    }
    if fs::canonicalize(&path)
        .is_ok_and(|real| relative_within(&real, &real_directory(&boundary)).is_none())
    {
        return DiagnosticCode::ImportSymlinkEscape;
    }
    DiagnosticCode::ImportOutsideSource
}

fn confined_import_path(
    target: &str,
    source_path: &Path,
    boundaries: &[PathBuf],
) -> Option<(PathBuf, PathBuf)> {
    let source_dir = source_path.parent().unwrap_or_else(|| Path::new("."));
    let (path, _) = import_target_path(target, source_dir)?;
    let boundary = import_boundary_for_path(&path, boundaries)?;
    if fs::canonicalize(&path)
        .is_ok_and(|real| relative_within(&real, &real_directory(&boundary)).is_none())
    {
        return None;
    }
    Some((path, boundary))
}

fn import_target_path(target: &str, source_dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut value = target.to_owned();
    if target == "~" || target.starts_with("~/") || target.starts_with("~\\") {
        let home = home_directory()?;
        value = home
            .join(target[1..].trim_start_matches(['/', '\\']))
            .to_string_lossy()
            .into_owned();
    } else if target.starts_with('~') {
        return None;
    }
    let path = PathBuf::from(value);
    let path = if path.is_absolute() {
        absolute_path(&path)
    } else {
        absolute_path(&source_dir.join(path))
    };
    Some((path, PathBuf::new()))
}

fn import_boundary_for_path(path: &Path, boundaries: &[PathBuf]) -> Option<PathBuf> {
    boundaries
        .iter()
        .find(|boundary| relative_within(path, boundary).is_some())
        .map(|boundary| absolute_path(boundary))
}

fn user_instruction_import_roots(user_dir: &Path) -> Vec<PathBuf> {
    let mut roots = vec![absolute_path(user_dir)];
    if let Some(home) = home_directory() {
        for name in [".reasonix", ".agents", ".agent", ".claude"] {
            roots.push(absolute_path(&home.join(name)));
        }
    }
    let mut seen = HashSet::new();
    roots.retain(|root| !root.as_os_str().is_empty() && seen.insert(root.clone()));
    roots
}

fn home_directory() -> Option<PathBuf> {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE");
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME");
    home.filter(|value| !value.is_empty()).map(PathBuf::from)
}

fn read_confined_document(path: &Path, boundary: &Path) -> ReadOutcome {
    let boundary_path = absolute_path(boundary);
    let boundary = real_directory(boundary);
    let path = absolute_path(path);
    if relative_within(&path, &boundary_path).is_none()
        && relative_within(&path, &boundary).is_none()
    {
        return ReadOutcome {
            body: None,
            identity: PathBuf::new(),
            escape: true,
        };
    }
    let real = match fs::canonicalize(&path) {
        Ok(real) => real,
        Err(_) => {
            return ReadOutcome {
                body: None,
                identity: physical_identity(&path),
                escape: false,
            };
        }
    };
    let Some(relative) = relative_within(&real, &boundary) else {
        return ReadOutcome {
            body: None,
            identity: real,
            escape: true,
        };
    };
    let identity = real.clone();
    let Ok(directory) = Dir::open_ambient_dir(&boundary, ambient_authority()) else {
        return ReadOutcome {
            body: None,
            identity,
            escape: false,
        };
    };
    let Ok(bytes) = directory.read(relative) else {
        return ReadOutcome {
            body: None,
            identity,
            escape: false,
        };
    };
    let body = String::from_utf8_lossy(&decode_to_utf8(&bytes))
        .trim()
        .to_owned();
    ReadOutcome {
        body: (!body.is_empty()).then_some(body),
        identity,
        escape: false,
    }
}

pub fn import_targets(body: &str) -> Vec<String> {
    body.split('\n').filter_map(parse_import_target).collect()
}

fn parse_import_target(line: &str) -> Option<String> {
    let line = line.trim();
    let target = line.strip_prefix('@')?;
    if target.is_empty() || target.contains([' ', '\t']) {
        return None;
    }
    if !target.contains(['/', '\\']) && !target.contains('.') {
        return None;
    }
    Some(target.to_owned())
}

fn directory_chain(root: &Path, target: &Path) -> Vec<PathBuf> {
    let Some(relative) = relative_within(target, root) else {
        return vec![root.to_path_buf()];
    };
    let mut chain = vec![root.to_path_buf()];
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component.as_os_str());
        chain.push(current.clone());
    }
    chain
}

fn nearest_git_root(directory: &Path) -> Option<PathBuf> {
    let mut current = absolute_path(directory);
    loop {
        if current.join(".git").exists() {
            return Some(current);
        }
        let parent = current.parent()?.to_path_buf();
        if parent == current {
            return None;
        }
        current = parent;
    }
}

pub(super) fn absolute_path(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        return PathBuf::new();
    }
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    crate::checkpoint::path_clean::lexical_clean(&absolute)
}

fn real_directory(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| absolute_path(path))
}

fn physical_identity(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| absolute_path(path))
}

fn paths_equal(left: &Path, right: &Path) -> bool {
    relative_within(left, right).is_some() && relative_within(right, left).is_some()
}

pub(super) fn relative_within(path: &Path, root: &Path) -> Option<PathBuf> {
    let path_components = path.components().collect::<Vec<_>>();
    let root_components = root.components().collect::<Vec<_>>();
    if root_components.len() > path_components.len() {
        return None;
    }
    for (path_component, root_component) in path_components.iter().zip(&root_components) {
        if !components_equal(*path_component, *root_component) {
            return None;
        }
    }
    let mut relative = PathBuf::new();
    for component in &path_components[root_components.len()..] {
        relative.push(component.as_os_str());
    }
    Some(relative)
}

fn components_equal(left: Component<'_>, right: Component<'_>) -> bool {
    #[cfg(windows)]
    {
        reasonix_core::simple_fold::equal_os_str(left.as_os_str(), right.as_os_str())
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&#34;")
        .replace('\'', "&#39;")
}
