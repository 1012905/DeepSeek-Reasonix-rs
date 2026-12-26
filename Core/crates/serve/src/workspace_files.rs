//! The workspace file surface: `GET /workspaces`, `GET /workspace/files`, and
//! `GET`/`PUT /workspace/file` — Go `serve/workspace_files.go` over
//! `base/workspacefile/file.go` and `serve/workspace.go:39-65`. The folder listing
//! is [`crate::workspace_listing`]; the preview pair and the image route are
//! [`crate::workspace_preview`]; all share this module's service and causes.
//!
//! Confinement is one seam and it is the state crate's: every path reaches the
//! disk through [`reasonix_state::checkpoint`], which rejects an ancestor
//! symlink and anything resolving outside the named root. Nothing here decides
//! containment a second time.

use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Query, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use reasonix_config::RootEnv;
use reasonix_config::project_grants::ProjectGrantStore;
use reasonix_config::root_load::{LoadForRootOptions, load_for_root};
use reasonix_config::same_path;
use reasonix_config::workspace_roots::vet_readable_root;
use reasonix_session::turns::TurnController;
use reasonix_state::checkpoint::{self, PathError, SecureError};
use serde::{Deserialize, Serialize};

use crate::host_grants::HostGrants;
use crate::refuse::{self, Reason};
use crate::router::{write_json, write_json_cached};
use crate::workspace_list::{WorkspaceListContext, workspaces};
use crate::workspace_listing::{ListFailure, list_folder, search_files};

/// Go `maxWorkspaceFile` (`workspace_files.go:17`), the same figure as
/// `TextLimit` (`base/workspacefile/file.go:18`): read and save share one ceiling.
const TEXT_LIMIT: i64 = 2 << 20;
/// Go `ImageLimit` (`file.go:19`).
const IMAGE_LIMIT: i64 = 10 << 20;
/// Go `PDFLimit` and `OfficeLimit` (`file.go:20-21`), one figure each.
const DOCUMENT_LIMIT: i64 = 32 << 20;

/// Go `http.MaxBytesReader(w, r.Body, maxWorkspaceFile+4096)`
/// (`workspace_files.go:126`): the save body's cap, wider than the content.
const WRITE_BODY_LIMIT: usize = TEXT_LIMIT as usize + 4096;

/// Where one mounted route reads: the runtime's workspace folder, the home the
/// grant record lives in, and the two seams `GET /workspaces` answers from.
#[derive(Clone)]
pub(crate) struct FilesTarget {
    pub(crate) home: PathBuf,
    pub(crate) binding: RootEnv,
    pub(crate) root: String,
    pub(crate) ctrl: Option<Arc<TurnController>>,
    pub(crate) grants: HostGrants,
    pub(crate) workspaces: WorkspaceListContext,
}

/// The registrations of `workspace_files.go` and `workspace.go:39` (Go
/// routes.go:111, :117, :118, :121). The read and the save share a path, so they
/// are one registration; the mux is per-runtime, so both faces answer.
pub(crate) fn workspace_file_routes(target: FilesTarget) -> Router {
    Router::new()
        .route("/workspaces", get(list_workspaces).fallback(wrong_method))
        .route("/workspace/files", get(read_listing).fallback(wrong_method))
        .route(
            "/workspace/file",
            get(read_file).put(write_file).fallback(wrong_method),
        )
        .with_state(target)
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

// ---------------------------------------------------------------------------
// Wire shapes. The shell's mirrors are `port/workspace.ts:86-138`.
// ---------------------------------------------------------------------------

/// Go `workspaceFile` (`workspace_files.go:19-29`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspaceFile {
    pub(crate) path: String,
    pub(crate) content: String,
    pub(crate) revision: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) observed_version: String,
    /// The granted folder a read-only file came from; empty for the workspace.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) root: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) read_only: bool,
}

/// Go `workspacefile.Ref` (`file.go:34-37`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FileRef {
    pub(crate) path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) root: String,
}

/// Go `workspacefile.Info` (`file.go:39-46`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PreviewInfo {
    pub(crate) r#ref: FileRef,
    pub(crate) kind: &'static str,
    pub(crate) size: i64,
    pub(crate) version: String,
    pub(crate) limit: i64,
    pub(crate) read_only: bool,
}

/// Go `s.workspaces`' response struct (`workspace.go:51-56`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkspacesView {
    current: String,
    can_switch: bool,
    can_isolate: bool,
    recents: Vec<WorkspaceEntry>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    isolated: bool,
}

/// Go's anonymous `workspaceView` (`workspace.go:41-44`), named as the shell
/// names it (`port/workspace.ts:125-128`).
#[derive(Debug, Serialize)]
struct WorkspaceEntry {
    path: String,
    name: String,
}

// ---------------------------------------------------------------------------
// Typed causes.
// ---------------------------------------------------------------------------

/// Why a confined read stopped: the seven sentinels of Go
/// `base/workspacefile/file.go:24-32` as variants, plus the I/O arm
/// `refuseOpen` answers 500 for. Which code each becomes belongs to the route,
/// so the service reports the cause and never a status.
#[derive(Debug)]
pub(crate) enum FileFailure {
    /// `ErrDenied` — outside the authorized roots, or refused by one of them.
    Denied,
    /// `ErrMissing`.
    Missing,
    /// `ErrNotFile` — not a regular file.
    NotFile,
    /// `ErrTooLarge`.
    TooLarge,
    /// `ErrNotText`.
    NotText,
    /// `ErrUnsupported`.
    Unsupported,
    /// `ErrChanged` — the file moved while it was being read.
    Changed,
    /// No preview meaning at all: the operating system said something else.
    Failed(String),
}

impl FileFailure {
    /// Go `refuseOpen` (`workspace_files.go:48-58`): only a file that is not
    /// there is "missing", and a cause the reader can act on is never a 500.
    pub(crate) fn refuse_open(&self) -> Response {
        match self {
            Self::Missing => refused(
                StatusCode::NOT_FOUND,
                refuse::WORKSPACE_FILE_MISSING,
                &self.message(),
            ),
            Self::Denied => refused(
                StatusCode::FORBIDDEN,
                refuse::WORKSPACE_PREVIEW_DENIED,
                &self.message(),
            ),
            other => refused(
                StatusCode::INTERNAL_SERVER_ERROR,
                refuse::WORKSPACE_FILE_FAILED,
                &other.message(),
            ),
        }
    }

    /// The sentence Go carries as `err.Error()`; the dotted code is the identity.
    pub(crate) fn message(&self) -> String {
        match self {
            Self::Denied => DENIED.to_owned(),
            Self::Missing => MISSING.to_owned(),
            Self::NotFile => NOT_FILE.to_owned(),
            Self::TooLarge => TOO_LARGE.to_owned(),
            Self::NotText => NOT_TEXT.to_owned(),
            Self::Unsupported => UNSUPPORTED.to_owned(),
            Self::Changed => CHANGED.to_owned(),
            Self::Failed(detail) => detail.clone(),
        }
    }
}

/// Go's sentinel sentences (`file.go:25-31`), spelled once here.
const DENIED: &str = "file is outside authorized roots";
const MISSING: &str = "file does not exist";
const NOT_FILE: &str = "not a regular file";
const TOO_LARGE: &str = "file exceeds preview limit";
const NOT_TEXT: &str = "file is not UTF-8 text";
const UNSUPPORTED: &str = "file format has no preview";
const CHANGED: &str = "file changed during preview read";

pub(crate) fn refused(status: StatusCode, code: &'static str, message: &str) -> Response {
    refuse::refuse_response(status, &Reason::new(code, message))
}

// ---------------------------------------------------------------------------
// Paths.
// ---------------------------------------------------------------------------

/// Go `filepath.IsLocal` (`workspace_files.go:38`): relative, and nowhere along
/// it does the path climb above the folder it started in.
fn is_local(path: &Path) -> bool {
    if path.as_os_str().is_empty() || path.is_absolute() || path.has_root() {
        return false;
    }
    if !checkpoint::local_name(path) {
        return false;
    }
    let mut depth = 0usize;
    for component in path.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return false,
        }
    }
    depth > 0
}

/// Go `workspacePath` (`workspace_files.go:36-42`): slash-to-native, cleaned,
/// and neither the folder itself nor an escape from it.
pub(crate) fn workspace_path(raw: &str) -> Option<PathBuf> {
    let slashed = raw.trim().replace('/', std::path::MAIN_SEPARATOR_STR);
    let cleaned = reasonix_config::paths::clean_path(Path::new(&slashed));
    (cleaned != Path::new(".") && is_local(&cleaned)).then_some(cleaned)
}

/// Go `filepath.ToSlash` on a path this module keeps native.
pub(crate) fn to_slash(path: &Path) -> String {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(part) => part.to_str().map(str::to_owned),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// A relative path in this OS's spelling, from either spelling.
pub(crate) fn from_slash(path: &str) -> PathBuf {
    PathBuf::from(path.replace('/', std::path::MAIN_SEPARATOR_STR))
}

/// Go `fileRevision` (`workspace_files.go:31-34`): the save's compare-and-set
/// token, which turns a stale edit into a typed 409 instead of a lost write.
fn file_revision(data: &[u8]) -> String {
    use sha2::Digest as _;
    format!("{:x}", sha2::Sha256::digest(data))
}

/// Go `filepath.Ext` (`file.go:219`): the last dot of the final element, a
/// leading one included, so `.md` reads as markdown and not as a bare name.
/// [`Path::extension`] is not this function: it answers `None` for a leading dot.
pub(crate) fn extension(path: &str) -> String {
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match base.rfind('.') {
        Some(at) => base[at..].to_lowercase(),
        None => String::new(),
    }
}

/// Go `workspacefile.Format` (`file.go:218-237`): the preview kind and the
/// ceiling that bounds it, decided by name and never by sniffed bytes.
fn format_of(path: &str) -> (&'static str, i64) {
    match extension(path).as_str() {
        ".md" | ".markdown" | ".mdx" => ("markdown", TEXT_LIMIT),
        ".html" | ".htm" => ("html", TEXT_LIMIT),
        ".csv" | ".tsv" => ("table", TEXT_LIMIT),
        ".pdf" => ("pdf", DOCUMENT_LIMIT),
        ".png" | ".jpg" | ".jpeg" | ".gif" | ".webp" | ".avif" | ".bmp" | ".ico" | ".svg" => {
            ("image", IMAGE_LIMIT)
        }
        ".docx" | ".xlsx" => ("office", DOCUMENT_LIMIT),
        ".doc" | ".xls" | ".ppt" | ".pptx" | ".zip" | ".gz" | ".7z" | ".rar" | ".exe" | ".dll"
        | ".bin" => ("unsupported", 0),
        _ => ("text", TEXT_LIMIT),
    }
}

/// Go `workspacefile.metadata` (`file.go:142-147`). The version is the file's own
/// `(mtime, size)` pair, which is exactly what the `ErrChanged` re-test compares.
fn metadata(r#ref: &FileRef, info: &std::fs::Metadata) -> PreviewInfo {
    let (kind, limit) = format_of(&r#ref.path);
    PreviewInfo {
        r#ref: r#ref.clone(),
        kind,
        size: info.len() as i64,
        version: version_of(info),
        limit,
        read_only: !r#ref.root.is_empty(),
    }
}

fn version_of(info: &std::fs::Metadata) -> String {
    let nanos = info
        .modified()
        .ok()
        .and_then(|when| when.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0i64, |span| span.as_nanos() as i64);
    format!("{nanos}:{}", info.len())
}

// ---------------------------------------------------------------------------
// The bounded reader (Go `base/workspacefile.Service`).
// ---------------------------------------------------------------------------

/// Go `workspacefile.Service` (`file.go:49-52`): roots its host already
/// authorized. Every read is confined to one of them by the state seam.
pub(crate) struct Files {
    pub(crate) primary: String,
    pub(crate) extra: Vec<String>,
}

impl Files {
    /// Go `Service.open` (`file.go:74-91`): the ref names a local relative path
    /// and either the primary root or one of the granted extras. The path is
    /// handed to the seam unopened, so containment stays the seam's decision.
    fn base_for(&self, r#ref: &FileRef) -> Result<PathBuf, FileFailure> {
        if !is_local(&from_slash(&r#ref.path)) {
            return Err(FileFailure::Denied);
        }
        if r#ref.root.is_empty() || same_path(Path::new(&r#ref.root), Path::new(&self.primary)) {
            return Ok(PathBuf::from(&self.primary));
        }
        self.extra
            .iter()
            .find(|extra| same_path(Path::new(extra), Path::new(&r#ref.root)))
            .map(PathBuf::from)
            .ok_or(FileFailure::Denied)
    }

    /// Opens the confined regular file behind `ref` with the metadata the open
    /// settled (Go `file.go:92-129`). The type test runs on the handle, so it
    /// judges the file that was opened and not the name that was typed.
    pub(crate) fn open(
        &self,
        r#ref: &FileRef,
    ) -> Result<(std::fs::File, PreviewInfo), FileFailure> {
        let base = self.base_for(r#ref)?;
        let file = checkpoint::open_workspace_file(&base, &from_slash(&r#ref.path))
            .map_err(classify_secure)?;
        let info = file
            .metadata()
            .map_err(|source| FileFailure::Failed(source.to_string()))?;
        if !info.is_file() {
            return Err(FileFailure::NotFile);
        }
        Ok((file, metadata(r#ref, &info)))
    }

    /// Go `Service.Info` (`file.go:148-162`).
    pub(crate) fn info(&self, r#ref: &FileRef) -> Result<PreviewInfo, FileFailure> {
        self.open(r#ref).map(|(_, info)| info)
    }

    /// Go `Service.Content` (`file.go:164-166`) over `content` (`file.go:172-216`).
    pub(crate) fn content(&self, r#ref: &FileRef) -> Result<(Vec<u8>, PreviewInfo), FileFailure> {
        self.read(r#ref, false)
    }

    /// Go `Service.Text` (`file.go:168-170`): the same bounded read under the
    /// text ceiling, whatever the name's format would have chosen.
    pub(crate) fn text(&self, r#ref: &FileRef) -> Result<(Vec<u8>, PreviewInfo), FileFailure> {
        self.read(r#ref, true)
    }

    fn read(
        &self,
        r#ref: &FileRef,
        text_only: bool,
    ) -> Result<(Vec<u8>, PreviewInfo), FileFailure> {
        let (mut file, mut info) = self.open(r#ref)?;
        if text_only {
            info.kind = "text";
            info.limit = TEXT_LIMIT;
        }
        if info.kind == "unsupported" {
            return Err(FileFailure::Unsupported);
        }
        if info.size > info.limit {
            return Err(FileFailure::TooLarge);
        }
        let mut data = Vec::new();
        (&mut file)
            .take(info.limit as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|source| FileFailure::Failed(source.to_string()))?;
        // Go reads one byte past the ceiling, which is what tells a file that
        // fits from one whose recorded size lied about it.
        if data.len() as i64 > info.limit {
            return Err(FileFailure::TooLarge);
        }
        let after = file
            .metadata()
            .map_err(|source| FileFailure::Failed(source.to_string()))?;
        if version_of(&after) != info.version {
            return Err(FileFailure::Changed);
        }
        if !matches!(info.kind, "pdf" | "image" | "office")
            && (std::str::from_utf8(&data).is_err() || data.contains(&0))
        {
            return Err(FileFailure::NotText);
        }
        Ok((data, info))
    }
}

/// Go `classify` (`file.go:132-140`) read off this seam's own error: the state
/// crate already says which of these a failure is, so the route never re-reads a
/// sentence to learn what happened.
fn classify_secure(error: SecureError) -> FileFailure {
    let source = match &error {
        SecureError::Io { source, .. }
        | SecureError::Rename { source, .. }
        | SecureError::JsonRead { source, .. }
        | SecureError::Path(PathError::Io { source, .. }) => source.kind(),
        // A name that resolves above the tree, an ancestor link, a relative path
        // with no root, a target that is the root itself: each is the root
        // refusing, which is Go's `ErrDenied`.
        _ => return FileFailure::Denied,
    };
    match source {
        std::io::ErrorKind::NotFound => FileFailure::Missing,
        std::io::ErrorKind::PermissionDenied => FileFailure::Denied,
        _ => FileFailure::Failed(error.to_string()),
    }
}

// ---------------------------------------------------------------------------
// Granted read roots (Go `serve/workspace_image.go:64-81`).
// ---------------------------------------------------------------------------

/// Go `Controller.WorkspaceRoots` then `ReadableExtraRoots`
/// (`control/workspace_roots.go:36-75`): the granted folders that still pass the
/// vetting a grant had to pass when it was stored. A hand-edited grant naming a
/// protected folder stays listed for withdrawal by `/workspace/roots` and reads
/// through nothing here.
fn readable_extra_roots(
    home: &Path,
    binding: &RootEnv,
    primary: &str,
) -> Result<Vec<String>, String> {
    if primary.is_empty() {
        return Ok(Vec::new());
    }
    let grant = ProjectGrantStore::new(home)
        .grant(primary)
        .map_err(|source| source.to_string())?;
    let config = load_for_root(
        binding,
        Path::new(primary),
        LoadForRootOptions {
            with_project: true,
            migrate_on_disk: false,
        },
    );
    Ok(crate::workspace_roots::absolute_entries(&grant.allow_write)
        .into_iter()
        .filter(|entry| vet_readable_root(&config, binding, primary, entry).is_ok())
        .collect())
}

/// Go `Server.readRoot` (`workspace_image.go:64-81`): the workspace, or a folder
/// this workspace was granted. An ungranted folder is refused with its own name,
/// because that is the thing the reader has to change.
#[allow(clippy::result_large_err)] // the refusal is a response, not a boxed error
pub(crate) async fn read_root(target: &FilesTarget, named: &str) -> Result<PathBuf, Response> {
    let asked = named.trim();
    let primary = PathBuf::from(target.root.trim());
    if asked.is_empty() || same_path(Path::new(asked), &primary) {
        return Ok(primary);
    }
    let extras = spawn_extras(target).await.map_err(|detail| {
        refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            refuse::WORKSPACE_FILE_FAILED,
            &detail,
        )
    })?;
    if extras
        .iter()
        .any(|extra| same_path(Path::new(extra), Path::new(asked)))
    {
        return Ok(PathBuf::from(asked));
    }
    Err(refuse::refuse_response(
        StatusCode::FORBIDDEN,
        &Reason::new(
            refuse::WORKSPACE_ROOT_NOT_GRANTED,
            "that folder is not one this workspace was granted",
        )
        .with_param("root", asked.to_owned()),
    ))
}

/// The grant read, off the async workers: it opens the grant record and the
/// project config under it.
pub(crate) async fn spawn_extras(target: &FilesTarget) -> Result<Vec<String>, String> {
    let home = target.home.clone();
    let binding = target.binding.clone();
    let root = target.root.clone();
    tokio::task::spawn_blocking(move || readable_extra_roots(&home, &binding, &root))
        .await
        .unwrap_or_else(|_| Err("grant read task ended".to_owned()))
}

impl FilesTarget {
    /// The service the preview routes build: the workspace plus every folder
    /// still cleared for reading (Go `control.previewFiles`,
    /// `session/control/workspace_preview.go:10-13`).
    #[allow(clippy::result_large_err)] // the refusal is a response, not a boxed error
    pub(crate) async fn preview_files(&self) -> Result<Files, Response> {
        let extra = spawn_extras(self).await.map_err(|detail| {
            refused(
                StatusCode::INTERNAL_SERVER_ERROR,
                refuse::WORKSPACE_PREVIEW_FAILED,
                &detail,
            )
        })?;
        Ok(Files {
            primary: self.root.trim().to_owned(),
            extra,
        })
    }
}

// ---------------------------------------------------------------------------
// Handlers.
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ListingQuery {
    q: String,
    path: String,
    hidden: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ReadQuery {
    path: String,
    root: String,
}

/// Go `s.workspaces` (`workspace.go:39-65`): `canSwitch` is the server's answer
/// and never the client's guess, and a paired device holds no grant, so
/// `HostGrants::at` decides both flags from the request's own reach.
async fn list_workspaces(State(target): State<FilesTarget>, request: Request) -> Response {
    let current = target.root.clone();
    let recents: Vec<WorkspaceEntry> = workspaces(&target.workspaces)
        .into_iter()
        .filter(|path| path != &current)
        .map(|path| WorkspaceEntry {
            name: reasonix_session::paths::root_name(&path),
            path,
        })
        .collect();
    let can_switch = target.grants.at(&request).workspace_switch;
    let headers = request.headers().clone();
    let can_isolate = can_switch && worktree_available(&target).await;
    let isolated = reasonix_platform::worktree::is_managed_path(
        &current,
        &target.binding.delivery_worktree_dir().to_string_lossy(),
    );
    write_json_cached(
        &headers,
        &WorkspacesView {
            current,
            can_switch,
            can_isolate,
            recents,
            isolated,
        },
    )
}

/// Go `worktree.Inspect(ctx, workspaceRepo(ctl())).Available` (`workspace.go:59`,
/// `changes.go:141-146`). The probe runs git, so it stays off the async workers,
/// and a controller that names no repository takes the reference's fallback.
async fn worktree_available(target: &FilesTarget) -> bool {
    let repo = target
        .ctrl
        .as_ref()
        .and_then(|ctrl| ctrl.git_repo("").ok())
        .unwrap_or_else(|| reasonix_platform::git::Repo {
            dir: target.root.clone(),
            ..Default::default()
        });
    tokio::task::spawn_blocking(move || reasonix_platform::worktree::inspect(&repo, None))
        .await
        .is_ok_and(|availability| availability.available)
}

/// Go `s.workspaceFiles` (`workspace_files.go:60-94`).
async fn read_listing(
    State(target): State<FilesTarget>,
    Query(query): Query<ListingQuery>,
) -> Response {
    let root = target.root.clone();
    let search = query.q.trim().to_lowercase();
    let dots = query.hidden == "1";
    let requested = if query.path.trim().is_empty() {
        String::new()
    } else {
        match workspace_path(&query.path) {
            Some(path) => to_slash(&path),
            None => return path_outside_tree(),
        }
    };
    let outcome = tokio::task::spawn_blocking(move || {
        if search.is_empty() {
            list_folder(&root, &requested, dots)
        } else {
            search_files(&root, &search, dots)
        }
    })
    .await
    .unwrap_or_else(|_| Err(ListFailure::Failed("listing task ended".to_owned())));
    match outcome {
        Ok(listing) => write_json(&listing),
        Err(ListFailure::OutsideTree) => path_outside_tree(),
        Err(ListFailure::Missing) => refused(
            StatusCode::NOT_FOUND,
            refuse::WORKSPACE_FILE_MISSING,
            MISSING,
        ),
        Err(ListFailure::Failed(detail)) => refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            refuse::WORKSPACE_FILES_FAILED,
            &detail,
        ),
    }
}

/// Go `s.workspaceFileRead` (`workspace_files.go:96-122`): a file from the
/// workspace, or a read-only file from a folder this workspace was granted.
#[allow(clippy::result_large_err)] // read_root's refusal is a response
async fn read_file(State(target): State<FilesTarget>, Query(query): Query<ReadQuery>) -> Response {
    let path = match workspace_path(&query.path) {
        Some(path) => path,
        None => return path_outside_tree(),
    };
    let base = match read_root(&target, &query.root).await {
        Ok(base) => base,
        Err(refusal) => return refusal,
    };
    let relative = to_slash(&path);
    let from_grant = !same_path(&base, Path::new(target.root.trim()));
    // Go answers `Root` with the folder `readRoot` resolved, in its own spelling.
    let granted = base.to_string_lossy().into_owned();
    let outcome = tokio::task::spawn_blocking(move || {
        Files {
            primary: base.to_string_lossy().into_owned(),
            extra: Vec::new(),
        }
        .text(&FileRef {
            path: relative,
            root: String::new(),
        })
        .map(|(data, info)| (data, info.version))
    })
    .await
    .unwrap_or_else(|_| Err(FileFailure::Failed("read task ended".to_owned())));
    let (data, observed) = match outcome {
        Ok(read) => read,
        // Go `workspace_files.go:109-113`: the three "not text I can show"
        // answers are a bad request; the rest goes to `refuseOpen`.
        Err(error @ (FileFailure::TooLarge | FileFailure::NotFile | FileFailure::NotText)) => {
            return refused(
                StatusCode::BAD_REQUEST,
                refuse::WORKSPACE_FILE_UNREADABLE,
                &error.message(),
            );
        }
        Err(error) => return error.refuse_open(),
    };
    write_json(&WorkspaceFile {
        root: if from_grant { granted } else { String::new() },
        read_only: from_grant,
        path: to_slash(&path),
        content: String::from_utf8_lossy(&data).into_owned(),
        revision: file_revision(&data),
        observed_version: observed,
    })
}

/// Go `s.workspaceFileWrite` (`workspace_files.go:124-166`). The save always
/// writes the workspace itself: a granted folder is readable here and never
/// writable, which is what makes the read-only flag worth showing.
async fn write_file(State(target): State<FilesTarget>, request: Request) -> Response {
    let raw = match axum::body::to_bytes(request.into_body(), WRITE_BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return file_invalid(),
    };
    let input: WorkspaceFile = match serde_json::from_slice(&raw) {
        Ok(input) => input,
        Err(_) => return file_invalid(),
    };
    let path = match workspace_path(&input.path) {
        Some(path) => path,
        None => return path_outside_tree(),
    };
    let root = target.root.clone();
    let saved = tokio::task::spawn_blocking(move || save_file(&root, &path, &input))
        .await
        .unwrap_or_else(|_| Err(SaveFailure::Failed("write task ended".to_owned())));
    match saved {
        Ok(out) => write_json(&out),
        Err(SaveFailure::Changed) => refused(
            StatusCode::CONFLICT,
            refuse::WORKSPACE_FILE_CHANGED,
            "the file changed after it was opened",
        ),
        Err(SaveFailure::Unreadable(error)) => error.refuse_open(),
        Err(SaveFailure::Failed(detail)) => refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            refuse::WORKSPACE_FILE_FAILED,
            &detail,
        ),
    }
}

/// Why a save stopped. `Changed` is the one the caller answers by re-reading, so
/// it is never folded into the plain failure arm.
enum SaveFailure {
    Changed,
    Unreadable(FileFailure),
    Failed(String),
}

/// Go `workspaceFileWrite`'s compare-and-set (`workspace_files.go:135-161`): read
/// the current bytes through the seam, refuse while the revision disagrees, then
/// truncate the same confined target in place. `safe_path` is the containment
/// `open_workspace_file` itself runs, so the write adds no second boundary.
fn save_file(root: &str, path: &Path, input: &WorkspaceFile) -> Result<WorkspaceFile, SaveFailure> {
    let base = Path::new(root);
    let current = checkpoint::read_file(base, path)
        .map_err(|error| SaveFailure::Unreadable(classify_secure(error)))?;
    if file_revision(&current) != input.revision {
        return Err(SaveFailure::Changed);
    }
    let absolute = checkpoint::safe_path(base, path)
        .map_err(|source| SaveFailure::Failed(source.to_string()))?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&absolute)
        .map_err(|source| SaveFailure::Failed(source.to_string()))?;
    file.write_all(input.content.as_bytes())
        .and_then(|()| file.flush())
        .map_err(|source| SaveFailure::Failed(source.to_string()))?;
    drop(file);
    // Go answers with `Service.Info` and ignores its failure (`:163`), so an
    // unreadable version is left unstated rather than turned into a lost save.
    let observed = Files {
        primary: root.to_owned(),
        extra: Vec::new(),
    }
    .info(&FileRef {
        path: to_slash(path),
        root: String::new(),
    })
    .map(|info| info.version)
    .unwrap_or_default();
    Ok(WorkspaceFile {
        path: to_slash(path),
        content: input.content.clone(),
        revision: file_revision(input.content.as_bytes()),
        observed_version: observed,
        root: String::new(),
        read_only: false,
    })
}

// ---------------------------------------------------------------------------
// Refusals this family owns.
// ---------------------------------------------------------------------------

/// Go `workspace_files.go:69` and `:99`: `workspacePath`'s own sentence, which
/// both 400 arms carry as the message.
pub(crate) const PATH_OUTSIDE_MSG: &str = "path is not a workspace file";

pub(crate) fn path_outside_tree() -> Response {
    refused(
        StatusCode::BAD_REQUEST,
        refuse::WORKSPACE_PATH_OUTSIDE_TREE,
        PATH_OUTSIDE_MSG,
    )
}

/// Go `workspace_files.go:127` carries `err.Error()`; the parse error names types
/// and offsets, which tells a reader nothing about what to send instead.
fn file_invalid() -> Response {
    refused(
        StatusCode::BAD_REQUEST,
        refuse::WORKSPACE_FILE_INVALID,
        "the request body is not a workspace file",
    )
}

#[cfg(test)]
mod cause_tests {
    use super::*;

    async fn identity(response: Response) -> (u16, String) {
        let status = response.status().as_u16();
        let raw = axum::body::to_bytes(response.into_body(), 1 << 16)
            .await
            .expect("refusal body");
        let json: serde_json::Value = serde_json::from_slice(&raw).expect("refusal json");
        (status, json["code"].as_str().unwrap_or_default().to_owned())
    }

    /// Go `refuseOpen` (`workspace_files.go:48-58`): absence keeps its own 404,
    /// a root that said no keeps its 403, and every other cause is the 500 with
    /// the read's name — never a third reading of the first two.
    #[tokio::test]
    async fn refuse_open_names_the_missing_the_denied_and_the_rest() {
        let arms: [(FileFailure, u16, &str); 4] = [
            (FileFailure::Missing, 404, refuse::WORKSPACE_FILE_MISSING),
            (FileFailure::Denied, 403, refuse::WORKSPACE_PREVIEW_DENIED),
            (FileFailure::Changed, 500, refuse::WORKSPACE_FILE_FAILED),
            (
                FileFailure::Failed("locked by another reader".to_owned()),
                500,
                refuse::WORKSPACE_FILE_FAILED,
            ),
        ];
        for (failure, status, code) in arms {
            let (got_status, got_code) = identity(failure.refuse_open()).await;
            assert_eq!(
                (got_status, got_code.as_str()),
                (status, code),
                "arm {code}"
            );
        }
    }

    /// Go `workspacePath` over `filepath.IsLocal`: the local relative names
    /// survive, and everything absolute, climbing, empty, or self does not.
    #[test]
    fn workspace_path_admits_only_local_names() {
        for admitted in ["a.txt", "src/main.rs", "a/../b.txt", "dot.md"] {
            assert!(workspace_path(admitted).is_some(), "{admitted}");
        }
        for denied in ["", "   ", ".", "..", "a/../../b", "./.."] {
            assert!(workspace_path(denied).is_none(), "{denied}");
        }
        #[cfg(windows)]
        for denied in ["C:\\Windows\\win.ini", "\\\\server\\share", "a:b"] {
            assert!(workspace_path(denied).is_none(), "{denied}");
        }
        #[cfg(not(windows))]
        for denied in ["/etc/passwd", "/var/log/app.log"] {
            assert!(workspace_path(denied).is_none(), "{denied}");
        }
    }

    /// Go `filepath.Ext` reads a leading dot as the whole extension, which
    /// [`std::path::Path::extension`] does not: the preview format rides this.
    #[test]
    fn extension_keeps_the_go_leading_dot_reading() {
        assert_eq!(extension(".md"), ".md");
        assert_eq!(extension("dir/README.MD"), ".md");
        assert_eq!(extension("notes.txt"), ".txt");
        assert_eq!(extension("plain"), "");
        assert_eq!(extension("a.tar.gz"), ".gz");
    }
}
