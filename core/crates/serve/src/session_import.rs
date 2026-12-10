//! The two session-import routes the desktop window drives (Go
//! `hub_tree.go::importLegacySessions`, `composition_archive.go::importNativeSession`).
//!
//! A picked 1.x data folder is read, never written: the scan stays inside the
//! folder it was given, and every destination is derived from the state root,
//! so an import cannot land outside it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde::{Deserialize, Serialize};

use reasonix_session::paths::{project_session_dir, session_dir_for};
use reasonix_state::sessionstore::branch::BranchMeta;
use reasonix_state::sessionstore::composition_archive::{
    MAX_NATIVE_ARCHIVE_BYTES, NativeArchiveError, decode_native_archive,
};
use reasonix_state::sessionstore::legacy_migration::{self, SkippedSession as LegacySkipped};
use reasonix_state::sessionstore::new_session_path;
use reasonix_state::sessionstore::session::SaveError;
use reasonix_state::sessionstore::v4_import::{
    self, SkipReason as V4SkipReason, V4Origin, V4Placement,
};

use crate::refuse::{
    ARCHIVE_INVALID, ARCHIVE_TOO_LARGE, ARCHIVE_UNSUPPORTED, IMPORT_EXISTS,
    IMPORT_SOURCE_UNREADABLE, Reason, RefuseError, WORKSPACE_UNKNOWN, bad_body, missing_field,
    refuse_response, write_err,
};
use crate::router::{RouterState, write_json};

/// `POST /tree/sessions/import-legacy` body (Go `importLegacySessions`).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct LegacyBody {
    path: String,
    workspace: String,
}

/// One 1.x session the import left in place. `reason` is a `SkipReason` code;
/// `path` is the untouched entry in the source.
#[derive(Debug, Serialize)]
struct LegacySkipView {
    source: String,
    name: String,
    path: String,
    reason: &'static str,
}

/// The recovery answer the window renders (Go `legacyImportView`).
#[derive(Debug, Serialize)]
struct LegacyImportView {
    summary: String,
    imported: usize,
    warnings: usize,
    recognised: bool,
    skipped: Vec<LegacySkipView>,
}

/// `POST /tree/sessions/import-native` answer: where the conversation landed.
#[derive(Debug, Serialize)]
struct NativeImportView {
    path: String,
}

/// One legacy session store found under the folder the person picked.
struct Source {
    dir: PathBuf,
    label: String,
    v4: bool,
    /// 1.x Desktop's by-id store: the store itself names no workspace, so each
    /// conversation is placed through the registry and its own header.
    desktop: bool,
    owners: HashMap<String, String>,
    archived: HashSet<String>,
}

/// The 1.x Desktop registry (Go `desktop/workspace-state-v1.json`): which
/// workspace owns each conversation, and which ones the shell had filed away.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct DesktopRegistry {
    workspaces: HashMap<String, DesktopWorkspace>,
    #[serde(rename = "archivedSessionIds")]
    archived_session_ids: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct DesktopWorkspace {
    root: String,
    #[serde(rename = "sessionIds")]
    session_ids: Vec<String>,
}

/// Go `importLegacySessions`: recover past conversations from a chosen 1.x
/// data folder. A conversation goes back to the project it was made in; one
/// whose project is gone lands in the workspace the person selected.
pub(crate) async fn import_legacy_sessions(
    State(state): State<RouterState>,
    request: Request,
) -> Response {
    let body: LegacyBody = match read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let picked = body.path.trim().to_owned();
    if picked.is_empty() {
        return missing_field("path");
    }
    let workspace = body.workspace.trim().to_owned();
    if workspace.is_empty() {
        return missing_field("workspace");
    }
    let Some(workspace) = known_workspace(&state, &workspace) else {
        return unknown_workspace(&workspace);
    };
    let root = match readable_directory(&picked) {
        Ok(root) => root,
        Err(response) => return response,
    };
    let sources = legacy_sources(&root);
    if sources.is_empty() {
        return write_json(&LegacyImportView {
            summary: no_data_summary(),
            imported: 0,
            warnings: 0,
            recognised: false,
            skipped: Vec::new(),
        });
    }

    let state_root = state.hub.paths().state_root.clone();
    let fallback = session_dir_for(&state_root, &workspace);
    let routed: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let note = |root: &Path| -> Option<PathBuf> {
        let dir = project_session_dir(&state_root, &root.to_string_lossy())?;
        if let Ok(mut seen) = routed.lock() {
            let root = root.to_string_lossy().into_owned();
            if !seen.contains(&root) {
                seen.push(root);
            }
        }
        Some(dir)
    };
    let mut imported = 0usize;
    let mut errors = 0usize;
    let mut skipped: Vec<LegacySkipView> = Vec::new();

    for source in &sources {
        if source.v4 {
            let archived = &source.archived;
            let imported_as = |id: &str| desktop_start_meta(id, archived);
            let owners = &source.owners;
            let report = if source.desktop {
                v4_import::import_v4_from_routed(
                    &source.dir,
                    &fallback,
                    |origin: V4Origin| desktop_placement(origin, owners, &note),
                    imported_as,
                )
            } else {
                v4_import::import_v4_from_routed(
                    &source.dir,
                    &fallback,
                    |_| V4Placement {
                        dir: PathBuf::new(),
                        known: true,
                    },
                    imported_as,
                )
            };
            match report {
                Ok(report) => {
                    imported += report.imported;
                    for skip in report.skipped {
                        skipped.push(LegacySkipView {
                            source: source.label.clone(),
                            name: skip.name,
                            path: source.dir.join(skip.path).to_string_lossy().into_owned(),
                            reason: v4_reason(skip.reason),
                        });
                    }
                }
                Err(_) => errors += 1,
            }
            continue;
        }
        match legacy_migration::import_legacy_sessions_from_explicit_dir(
            &source.dir,
            &fallback,
            Some(&note),
        ) {
            Ok(result) => {
                imported += result.imported;
                for skip in result.report.skipped {
                    skipped.push(legacy_skip(&source.label, skip));
                }
            }
            Err(_) => errors += 1,
        }
    }

    let routed = routed.into_inner().unwrap_or_default();
    for root in &routed {
        // A project the import routed conversations back into is a folder the
        // person had in 1.x; without a place in the list they are unreachable.
        if let Err(error) = crate::workspace_list::add_remembered_workspace(&state.workspaces, root)
        {
            tracing::warn!(root = %root, error = %error, "serve: could not list an imported project");
        }
    }

    let warnings = errors + skipped.len();
    write_json(&LegacyImportView {
        summary: summary(imported, warnings),
        imported,
        warnings,
        recognised: true,
        skipped,
    })
}

/// Go `importNativeSession`: one exported session file, handed over as it is.
/// The upload is the raw archive when `workspace` rides the query, which is
/// the shape the window sends.
pub(crate) async fn import_native_session(
    State(state): State<RouterState>,
    request: Request,
) -> Response {
    let workspace = request
        .uri()
        .query()
        .and_then(query_value)
        .unwrap_or_default();
    let workspace = workspace.trim().to_owned();
    if workspace.is_empty() {
        return missing_field("workspace");
    }
    let Some(workspace) = known_workspace(&state, &workspace) else {
        return unknown_workspace(&workspace);
    };
    let raw = match axum::body::to_bytes(request.into_body(), MAX_NATIVE_ARCHIVE_BYTES + 1).await {
        Ok(raw) => raw,
        Err(_) => return bad_body(),
    };
    if raw.len() > MAX_NATIVE_ARCHIVE_BYTES {
        return archive_refusal(ARCHIVE_TOO_LARGE, "session archive exceeds safe limits");
    }
    let session = match decode_native_archive(&raw) {
        Ok(session) => session,
        Err(NativeArchiveError::ReplayLimit) => {
            return archive_refusal(ARCHIVE_TOO_LARGE, "session archive exceeds safe limits");
        }
        Err(error) if error.is_unsupported() => {
            return archive_refusal(ARCHIVE_UNSUPPORTED, "unsupported session archive version");
        }
        Err(_) => return archive_refusal(ARCHIVE_INVALID, "invalid session archive"),
    };
    let dir = session_dir_for(&state.hub.paths().state_root, &workspace);
    let path = new_session_path(&dir, "imported-agent");
    match session.save_if_absent(&path.to_string_lossy()) {
        Ok(()) => write_json(&NativeImportView {
            path: path.to_string_lossy().into_owned(),
        }),
        Err(SaveError::Exists) => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                IMPORT_EXISTS,
                "the destination already holds this conversation",
            )
            .with_param("path", path.to_string_lossy().into_owned()),
        ),
        Err(error) => write_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &RefuseError::Plain(error.to_string()),
        ),
    }
}

fn archive_refusal(code: &'static str, message: &str) -> Response {
    let status = if code == ARCHIVE_TOO_LARGE {
        StatusCode::PAYLOAD_TOO_LARGE
    } else {
        StatusCode::BAD_REQUEST
    };
    refuse_response(status, &Reason::new(code, message))
}

fn unknown_workspace(asked: &str) -> Response {
    refuse_response(
        StatusCode::FORBIDDEN,
        &Reason::new(WORKSPACE_UNKNOWN, "select a known workspace").with_param("root", asked),
    )
}

fn legacy_skip(source: &str, skip: LegacySkipped) -> LegacySkipView {
    LegacySkipView {
        source: source.to_owned(),
        name: skip.name,
        path: skip.path.to_string_lossy().into_owned(),
        reason: skip.reason.as_str(),
    }
}

fn v4_reason(reason: V4SkipReason) -> &'static str {
    match reason {
        V4SkipReason::TooLarge => "too_large",
        V4SkipReason::UnreadableFormat => "unreadable_format",
        V4SkipReason::SchemaUnsupported => "schema_unsupported",
        V4SkipReason::Permission => "permission",
        V4SkipReason::Corrupt => "corrupt",
        V4SkipReason::CopyFailed => "copy_failed",
        V4SkipReason::NoProject => "no_project",
    }
}

fn summary(imported: usize, warnings: usize) -> String {
    if warnings > 0 {
        return format!(
            "migration rescue completed with {warnings} warning(s): imported {imported} past session(s)"
        );
    }
    if imported > 0 {
        return format!("migration rescue complete: imported {imported} past session(s)");
    }
    no_data_summary()
}

fn no_data_summary() -> String {
    "migration rescue complete: no legacy data needed migration".to_owned()
}

/// The remembered folders plus the ones an open pane drives; a workspace the
/// hub does not list has no session directory to import into.
fn known_workspace(state: &RouterState, asked: &str) -> Option<String> {
    let mut known = crate::workspace_list::launch_workspaces(&state.workspaces);
    known.extend(crate::workspace_list::workspaces(&state.workspaces));
    known.extend(state.hub.runtimes().into_iter().map(|runtime| runtime.root));
    let asked = std::path::absolute(asked).ok()?;
    known
        .into_iter()
        .filter(|dir| !dir.trim().is_empty())
        .find(|dir| std::path::absolute(dir).is_ok_and(|dir| dir == asked))
}

fn query_value(query: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == "workspace").then(|| percent_decode(value))
    })
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let hex = |index: usize| -> Option<u8> {
        let byte = *bytes.get(index)?;
        let digit = (byte as char).to_digit(16)?;
        u8::try_from(digit).ok()
    };
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'+' => {
                out.push(b' ');
                at += 1;
            }
            b'%' if hex(at + 1).is_some() && hex(at + 2).is_some() => {
                let high = hex(at + 1).unwrap_or_default();
                let low = hex(at + 2).unwrap_or_default();
                out.push(high * 16 + low);
                at += 3;
            }
            byte => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The picked folder, once it is known to be a real directory this process
/// can list. A symlink is refused rather than followed: the scan is confined
/// to the folder the person named.
#[allow(clippy::result_large_err)]
fn readable_directory(picked: &str) -> Result<PathBuf, Response> {
    let path = PathBuf::from(picked);
    let abs = std::path::absolute(&path).unwrap_or(path);
    let unreadable = || {
        refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                IMPORT_SOURCE_UNREADABLE,
                "the legacy data folder could not be read",
            )
            .with_param("path", abs.to_string_lossy().into_owned()),
        )
    };
    let metadata = std::fs::symlink_metadata(&abs).map_err(|_| unreadable())?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(unreadable());
    }
    let canonical = abs.canonicalize().map_err(|_| unreadable())?;
    if std::fs::read_dir(&canonical).is_err() {
        return Err(unreadable());
    }
    Ok(canonical)
}

/// The session stores under a picked folder (Go
/// `explicitLegacySessionSources`): the flat `sessions` directories and the
/// `sessions-v4` stores of the three home spellings, 1.x Desktop's
/// `desktop-sessions-v5/by-id`, plus each project's own. A folder holding
/// none of them is probed as a store itself.
fn legacy_sources(picked: &Path) -> Vec<Source> {
    let mut out: Vec<Source> = Vec::new();
    for home in ["", ".reasonix", "reasonix"] {
        let base = PathBuf::from(home);
        let registry = desktop_registry(picked, home);
        add_source(
            &mut out,
            picked,
            base.join("sessions"),
            false,
            &registry,
            false,
        );
        add_source(
            &mut out,
            picked,
            base.join("sessions-v4"),
            true,
            &registry,
            false,
        );
        add_source(
            &mut out,
            picked,
            base.join("desktop-sessions-v5").join("by-id"),
            true,
            &registry,
            true,
        );
        let projects = picked.join(&base).join("projects");
        let Ok(entries) = std::fs::read_dir(&projects) else {
            continue;
        };
        let mut names: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| PathBuf::from(entry.file_name()))
            .collect();
        names.sort();
        for name in names {
            let project = base.join("projects").join(name);
            add_source(
                &mut out,
                picked,
                project.join("sessions"),
                false,
                &registry,
                false,
            );
            add_source(
                &mut out,
                picked,
                project.join("sessions-v4"),
                true,
                &registry,
                false,
            );
        }
    }
    if out.is_empty() {
        let registry = DesktopRegistry::default();
        add_source(&mut out, picked, PathBuf::new(), false, &registry, false);
        add_source(&mut out, picked, PathBuf::new(), true, &registry, false);
    }
    out
}

fn add_source(
    out: &mut Vec<Source>,
    picked: &Path,
    rel: PathBuf,
    v4: bool,
    registry: &DesktopRegistry,
    desktop: bool,
) {
    let dir = picked.join(&rel);
    let Some(dir) = confined_directory(picked, &dir) else {
        return;
    };
    let holds = if v4 {
        holds_v4_sessions(&dir)
    } else {
        looks_like_legacy_session_dir(&dir)
    };
    if !holds || out.iter().any(|seen| seen.dir == dir) {
        return;
    }
    let label = dir.to_string_lossy().into_owned();
    out.push(Source {
        dir,
        label,
        v4,
        desktop,
        owners: if desktop {
            desktop_owners(registry)
        } else {
            HashMap::new()
        },
        archived: desktop_archived(registry),
    });
}

/// Go `readDesktopRegistry`: an unreadable or malformed registry names no
/// owners and archives nothing, so those conversations fall back to the chosen
/// workspace and come back active.
fn desktop_registry(picked: &Path, home: &str) -> DesktopRegistry {
    let file = picked
        .join(home)
        .join("desktop")
        .join("workspace-state-v1.json");
    let Some(file) = confined_file(picked, &file) else {
        return DesktopRegistry::default();
    };
    std::fs::read(&file)
        .ok()
        .and_then(|raw| serde_json::from_slice::<DesktopRegistry>(&raw).ok())
        .unwrap_or_default()
}

fn desktop_owners(registry: &DesktopRegistry) -> HashMap<String, String> {
    let mut owners = HashMap::new();
    for workspace in registry.workspaces.values() {
        for id in &workspace.session_ids {
            owners.insert(id.clone(), workspace.root.clone());
        }
    }
    owners
}

fn desktop_archived(registry: &DesktopRegistry) -> HashSet<String> {
    registry
        .archived_session_ids
        .iter()
        .map(|id| id.trim())
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Go `routeV4`: by the registry's workspace root, else by the working folder
/// the conversation's own header records. A root that is known but gone falls
/// back to the chosen workspace; no root at all is not placed and is skipped.
fn desktop_placement(
    origin: V4Origin,
    owners: &HashMap<String, String>,
    note: &dyn Fn(&Path) -> Option<PathBuf>,
) -> V4Placement {
    let mut root = owners
        .get(&origin.id)
        .map(|root| root.trim())
        .unwrap_or_default()
        .to_owned();
    if root.is_empty() {
        root = origin.cwd.trim().to_owned();
    }
    if root.is_empty() {
        return V4Placement::default();
    }
    if !Path::new(&root).is_dir() {
        return V4Placement {
            dir: PathBuf::new(),
            known: true,
        };
    }
    V4Placement {
        dir: note(Path::new(&root)).unwrap_or_default(),
        known: true,
    }
}

/// Go `startMeta(isArchived(...))`: a conversation the old shell had filed
/// away lands archived, not in the everyday list.
fn desktop_start_meta(id: &str, archived: &HashSet<String>) -> BranchMeta {
    BranchMeta {
        archived: archived.contains(id),
        ..BranchMeta::default()
    }
}

/// A candidate store, only when it is a real directory inside the picked
/// folder: the scan never leaves the root it was given.
fn confined_directory(root: &Path, candidate: &Path) -> Option<PathBuf> {
    let metadata = std::fs::symlink_metadata(candidate).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return None;
    }
    let canonical = candidate.canonicalize().ok()?;
    canonical.starts_with(root).then_some(canonical)
}

/// A candidate file, only when it is a real file inside the picked folder.
fn confined_file(root: &Path, candidate: &Path) -> Option<PathBuf> {
    let metadata = std::fs::symlink_metadata(candidate).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return None;
    }
    let canonical = candidate.canonicalize().ok()?;
    canonical.starts_with(root).then_some(canonical)
}

/// Go `holdsV4Sessions`: a store holding any session folder, readable or not,
/// is still the person's 1.x history.
fn holds_v4_sessions(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry.file_type().is_ok_and(|kind| kind.is_dir())
            && !entry.file_name().to_string_lossy().starts_with('.')
            && entry.path().join("manifest.json").is_file()
    })
}

/// Go `dirLooksLikeLegacySessionDir`: a directory holding a transcript, an
/// event log or a backup, at its top or one project subdirectory down.
fn looks_like_legacy_session_dir(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let entries: Vec<_> = entries.flatten().collect();
    if entries
        .iter()
        .any(|entry| !is_dir(entry) && legacy_artifact_name(&entry.file_name().to_string_lossy()))
    {
        return true;
    }
    entries.iter().filter(|entry| is_dir(entry)).any(|entry| {
        if entry.file_name() == "subagents" {
            return false;
        }
        std::fs::read_dir(entry.path()).is_ok_and(|sub| {
            sub.flatten().any(|sub| {
                !is_dir(&sub) && legacy_artifact_name(&sub.file_name().to_string_lossy())
            })
        })
    })
}

fn is_dir(entry: &std::fs::DirEntry) -> bool {
    entry.file_type().is_ok_and(|kind| kind.is_dir())
}

fn legacy_artifact_name(name: &str) -> bool {
    name.ends_with(".events.jsonl") || name.ends_with(".jsonl") || name.ends_with(".jsonl.bak")
}

/// Reads the bounded JSON body leniently, as Go's plain `json.Decoder` does:
/// unknown fields ride through, a parse failure answers `bad_body`.
#[allow(clippy::result_large_err)]
async fn read_lenient<T: serde::de::DeserializeOwned>(request: Request) -> Result<T, Response> {
    let raw = match axum::body::to_bytes(request.into_body(), crate::refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return Err(bad_body()),
    };
    let mut de = serde_json::Deserializer::from_slice(&raw);
    match serde_ignored::deserialize(&mut de, |_| {}).ok() {
        Some(body) => Ok(body),
        None => Err(bad_body()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::AuthGate;
    use crate::gate::TOKEN_COOKIE;
    use crate::router::{RouterConfig, build_router_with_auth};
    use crate::workspace_list::WorkspaceListContext;
    use axum::body::Body;
    use axum::http::{HeaderValue, Method};
    use reasonix_session::hub::{Hub, HubPaths};
    use std::sync::Arc;
    use tower::ServiceExt as _;

    struct Fix {
        _tmp: tempfile::TempDir,
        ctx: WorkspaceListContext,
        state_root: PathBuf,
        workspace: String,
        source: PathBuf,
    }

    fn fix() -> Fix {
        let tmp = crate::test_support::tempdir();
        let state_root = tmp.path().join("state");
        std::fs::create_dir_all(&state_root).unwrap();
        let workspace = tmp.path().join("project");
        std::fs::create_dir_all(&workspace).unwrap();
        let source = tmp.path().join("go-home");
        std::fs::create_dir_all(&source).unwrap();
        let ctx = WorkspaceListContext {
            state_root: state_root.clone(),
            auto_workspace: state_root.join("workspaces").join("auto"),
            managed_root: tmp.path().join("worktrees"),
            limit: 0,
        };
        let file = reasonix_state::workspacelist::workspaces_file(&ctx.state_root);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            file,
            serde_json::json!({
                "paths": [workspace.to_string_lossy().into_owned()],
                "launch": workspace.to_string_lossy().into_owned(),
            })
            .to_string(),
        )
        .unwrap();
        Fix {
            _tmp: tmp,
            ctx,
            state_root,
            workspace: workspace.to_string_lossy().into_owned(),
            source,
        }
    }

    fn router(fix: &Fix) -> axum::Router {
        build_router_with_auth(
            Arc::new(Hub::new(HubPaths {
                state_root: fix.state_root.clone(),
            })),
            RouterConfig {
                workspaces: Some(fix.ctx.clone()),
                ..RouterConfig::default()
            },
            Arc::new(AuthGate::token_mode("tkn").expect("a configured token is usable")),
        )
    }

    async fn post(
        router: &axum::Router,
        path: &str,
        body: Vec<u8>,
    ) -> (StatusCode, serde_json::Value) {
        let cookie = HeaderValue::from_str(&format!("{TOKEN_COOKIE}=tkn")).unwrap();
        let request = axum::extract::Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .header(axum::http::header::COOKIE, cookie)
            .body(Body::from(body))
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, json)
    }

    fn legacy_body(fix: &Fix, path: &Path) -> Vec<u8> {
        serde_json::json!({
            "path": path.to_string_lossy().into_owned(),
            "workspace": fix.workspace,
        })
        .to_string()
        .into_bytes()
    }

    #[tokio::test]
    async fn a_bad_body_and_a_missing_path_answer_their_own_codes() {
        let fix = fix();
        let router = router(&fix);
        let (status, json) = post(
            &router,
            "/tree/sessions/import-legacy",
            b"not json".to_vec(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], crate::refuse::BAD_BODY);

        let (status, json) = post(
            &router,
            "/tree/sessions/import-legacy",
            serde_json::json!({ "path": "  ", "workspace": fix.workspace })
                .to_string()
                .into_bytes(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], crate::refuse::MISSING_FIELD);
        assert_eq!(json["params"]["field"], "path");
    }

    #[tokio::test]
    async fn an_unreadable_source_is_a_typed_refusal_and_writes_nothing() {
        let fix = fix();
        let router = router(&fix);
        let gone = fix.source.join("gone");
        let (status, json) = post(
            &router,
            "/tree/sessions/import-legacy",
            legacy_body(&fix, &gone),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], IMPORT_SOURCE_UNREADABLE);

        let file = fix.source.join("a-file");
        std::fs::write(&file, "x").unwrap();
        let (status, json) = post(
            &router,
            "/tree/sessions/import-legacy",
            legacy_body(&fix, &file),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], IMPORT_SOURCE_UNREADABLE);
    }

    #[tokio::test]
    async fn an_unknown_workspace_is_refused_before_the_source_is_read() {
        let fix = fix();
        let router = router(&fix);
        let (status, json) = post(
            &router,
            "/tree/sessions/import-legacy",
            serde_json::json!({
                "path": fix.source.to_string_lossy().into_owned(),
                "workspace": fix.source.join("elsewhere").to_string_lossy().into_owned(),
            })
            .to_string()
            .into_bytes(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(json["code"], WORKSPACE_UNKNOWN);
    }

    #[tokio::test]
    async fn a_folder_with_no_legacy_store_is_reported_unrecognised() {
        let fix = fix();
        let router = router(&fix);
        let (status, json) = post(
            &router,
            "/tree/sessions/import-legacy",
            legacy_body(&fix, &fix.source),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["recognised"], false);
        assert_eq!(json["imported"], 0);
        assert_eq!(json["skipped"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn a_legacy_session_lands_in_the_workspace_and_the_source_is_untouched() {
        let fix = fix();
        let sessions = fix.source.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let transcript = "{\"role\":\"user\",\"content\":\"from 1.x\"}\n";
        std::fs::write(sessions.join("chat.jsonl"), transcript).unwrap();
        let router = router(&fix);

        let (status, json) = post(
            &router,
            "/tree/sessions/import-legacy",
            legacy_body(&fix, &fix.source),
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["recognised"], true);
        assert_eq!(json["imported"], 1);
        assert_eq!(json["warnings"], 0);
        let dir = session_dir_for(&fix.state_root, &fix.workspace);
        assert_eq!(
            std::fs::read_to_string(dir.join("chat.jsonl")).unwrap(),
            transcript
        );
        assert_eq!(
            std::fs::read_to_string(sessions.join("chat.jsonl")).unwrap(),
            transcript
        );
    }

    #[tokio::test]
    async fn a_second_import_of_the_same_folder_imports_nothing_new() {
        let fix = fix();
        let sessions = fix.source.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(
            sessions.join("chat.jsonl"),
            "{\"role\":\"user\",\"content\":\"from 1.x\"}\n",
        )
        .unwrap();
        let router = router(&fix);
        post(
            &router,
            "/tree/sessions/import-legacy",
            legacy_body(&fix, &fix.source),
        )
        .await;
        let (status, json) = post(
            &router,
            "/tree/sessions/import-legacy",
            legacy_body(&fix, &fix.source),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["recognised"], true);
        assert_eq!(json["imported"], 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlinked_source_folder_is_refused_rather_than_followed() {
        let fix = fix();
        let outside = fix.source.join("real");
        std::fs::create_dir_all(outside.join("sessions")).unwrap();
        std::fs::write(
            outside.join("sessions").join("chat.jsonl"),
            "{\"role\":\"user\",\"content\":\"outside\"}\n",
        )
        .unwrap();
        let link = fix.source.join("link");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let router = router(&fix);

        let (status, json) = post(
            &router,
            "/tree/sessions/import-legacy",
            legacy_body(&fix, &link),
        )
        .await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], IMPORT_SOURCE_UNREADABLE);
        let dir = session_dir_for(&fix.state_root, &fix.workspace);
        assert!(!dir.join("chat.jsonl").exists());
    }

    fn native_archive() -> Vec<u8> {
        serde_json::json!({
            "format": "reasonix-native-session",
            "version": 2,
            "records": [
                {"role": "system", "content": "you are reasonix"},
                {"role": "user", "content": "hello"},
            ],
        })
        .to_string()
        .into_bytes()
    }

    #[tokio::test]
    async fn a_native_archive_lands_under_the_named_workspace() {
        let fix = fix();
        let router = router(&fix);
        let uri = format!(
            "/tree/sessions/import-native?workspace={}",
            fix.workspace.replace('\\', "%5C")
        );

        let (status, json) = post(&router, &uri, native_archive()).await;

        assert_eq!(status, StatusCode::OK);
        let path = json["path"].as_str().expect("the landed path");
        assert!(path.ends_with("-imported-agent.jsonl"), "{path}");
        let dir = session_dir_for(&fix.state_root, &fix.workspace);
        assert!(Path::new(path).starts_with(&dir), "{path}");
        assert!(Path::new(path).is_file());
    }

    #[tokio::test]
    async fn a_native_upload_without_a_workspace_names_the_missing_field() {
        let fix = fix();
        let router = router(&fix);
        let (status, json) = post(&router, "/tree/sessions/import-native", native_archive()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], crate::refuse::MISSING_FIELD);
        assert_eq!(json["params"]["field"], "workspace");
    }

    #[tokio::test]
    async fn an_invalid_and_an_unsupported_archive_keep_their_own_codes() {
        let fix = fix();
        let router = router(&fix);
        let uri = format!(
            "/tree/sessions/import-native?workspace={}",
            fix.workspace.replace('\\', "%5C")
        );

        let (status, json) = post(&router, &uri, b"not an archive".to_vec()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], ARCHIVE_INVALID);

        let future = serde_json::json!({
            "format": "reasonix-native-session",
            "version": 999,
            "records": [{"role": "system", "content": "x"}],
        })
        .to_string()
        .into_bytes();
        let (status, json) = post(&router, &uri, future).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], ARCHIVE_UNSUPPORTED);
    }

    #[test]
    fn a_query_workspace_decodes_percent_and_plus() {
        assert_eq!(
            query_value("workspace=%2Ffolder+with+space"),
            Some("/folder with space".to_owned())
        );
        assert_eq!(query_value("other=1"), None);
        assert_eq!(query_value("workspace="), Some(String::new()));
    }

    #[test]
    fn a_store_is_only_recognised_when_it_holds_a_legacy_artifact() {
        let tmp = crate::test_support::tempdir();
        let empty = tmp.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(!looks_like_legacy_session_dir(&empty));

        let held = tmp.path().join("held");
        std::fs::create_dir_all(held.join("slug")).unwrap();
        std::fs::write(held.join("slug").join("chat.jsonl.bak"), "{}").unwrap();
        assert!(looks_like_legacy_session_dir(&held));

        let v4 = tmp.path().join("v4");
        std::fs::create_dir_all(v4.join("abc")).unwrap();
        std::fs::write(v4.join("abc").join("manifest.json"), "{}").unwrap();
        assert!(holds_v4_sessions(&v4));
        assert!(!holds_v4_sessions(&empty));
    }

    const DESKTOP_ID: &str = "0123456789abcdef0123456789abcdef";

    fn v4_store(dir: &Path, id: &str) {
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(id).join("manifest.json"), "{}").unwrap();
    }

    /// The picked folder as the handler hands it over: already canonical.
    fn picked_home(tmp: &tempfile::TempDir) -> PathBuf {
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        home.canonicalize().unwrap()
    }

    #[test]
    fn the_desktop_by_id_store_is_found_and_its_registry_is_read() {
        let tmp = crate::test_support::tempdir();
        let picked = picked_home(&tmp);
        let by_id = picked
            .join(".reasonix")
            .join("desktop-sessions-v5")
            .join("by-id");
        v4_store(&by_id, DESKTOP_ID);
        let registry = picked.join(".reasonix").join("desktop");
        std::fs::create_dir_all(&registry).unwrap();
        std::fs::write(
            registry.join("workspace-state-v1.json"),
            serde_json::json!({
                "workspaces": {
                    "w1": { "root": "C:/work/one", "sessionIds": [DESKTOP_ID] },
                },
                "archivedSessionIds": [DESKTOP_ID, "  "],
            })
            .to_string(),
        )
        .unwrap();

        let sources = legacy_sources(&picked);

        assert_eq!(sources.len(), 1);
        let source = &sources[0];
        assert!(source.v4 && source.desktop);
        assert_eq!(source.dir, by_id.canonicalize().unwrap());
        assert_eq!(
            source.owners.get(DESKTOP_ID).map(String::as_str),
            Some("C:/work/one")
        );
        assert_eq!(source.archived.len(), 1);
        assert!(source.archived.contains(DESKTOP_ID));
    }

    #[test]
    fn a_registry_that_cannot_be_read_names_no_owners_and_archives_nothing() {
        let tmp = crate::test_support::tempdir();
        let picked = picked_home(&tmp);
        let by_id = picked.join("desktop-sessions-v5").join("by-id");
        v4_store(&by_id, DESKTOP_ID);
        let registry = picked.join("desktop");
        std::fs::create_dir_all(&registry).unwrap();
        std::fs::write(registry.join("workspace-state-v1.json"), "not json").unwrap();

        let sources = legacy_sources(&picked);

        assert_eq!(sources.len(), 1);
        assert!(sources[0].owners.is_empty());
        assert!(sources[0].archived.is_empty());
    }

    #[test]
    fn a_folder_holding_no_store_is_probed_as_a_store_itself() {
        let tmp = crate::test_support::tempdir();
        let picked = picked_home(&tmp);
        v4_store(&picked, DESKTOP_ID);

        let sources = legacy_sources(&picked);

        assert_eq!(sources.len(), 1);
        assert!(sources[0].v4);
        assert!(!sources[0].desktop);
    }

    #[test]
    fn a_desktop_conversation_is_placed_by_the_registry_then_by_its_own_header() {
        let tmp = crate::test_support::tempdir();
        let owned = tmp.path().join("owned");
        std::fs::create_dir_all(&owned).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let gone = tmp.path().join("gone");
        let noted: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
        let note = |root: &Path| -> Option<PathBuf> {
            noted.lock().unwrap().push(root.to_path_buf());
            Some(root.join("sessions"))
        };

        let owners = HashMap::from([(DESKTOP_ID.to_owned(), owned.to_string_lossy().into_owned())]);
        let placed = desktop_placement(
            V4Origin {
                id: DESKTOP_ID.to_owned(),
                cwd: cwd.to_string_lossy().into_owned(),
            },
            &owners,
            &note,
        );
        assert_eq!(placed.dir, owned.join("sessions"));
        assert!(placed.known);

        let placed = desktop_placement(
            V4Origin {
                id: DESKTOP_ID.to_owned(),
                cwd: cwd.to_string_lossy().into_owned(),
            },
            &HashMap::new(),
            &note,
        );
        assert_eq!(placed.dir, cwd.join("sessions"));
        assert!(placed.known);

        let placed = desktop_placement(
            V4Origin {
                id: DESKTOP_ID.to_owned(),
                cwd: gone.to_string_lossy().into_owned(),
            },
            &HashMap::new(),
            &note,
        );
        assert!(placed.dir.as_os_str().is_empty());
        assert!(
            placed.known,
            "a known-but-gone root falls back, it is not skipped"
        );

        let placed = desktop_placement(
            V4Origin {
                id: DESKTOP_ID.to_owned(),
                cwd: String::new(),
            },
            &HashMap::new(),
            &note,
        );
        assert!(!placed.known, "no root at all is not placed");

        assert_eq!(noted.into_inner().unwrap(), vec![owned, cwd]);
    }

    #[test]
    fn an_archived_conversation_starts_archived_and_an_active_one_does_not() {
        let archived = HashSet::from([DESKTOP_ID.to_owned()]);
        assert!(desktop_start_meta(DESKTOP_ID, &archived).archived);
        assert!(!desktop_start_meta("fedcba9876543210fedcba9876543210", &archived).archived);
        assert!(!desktop_start_meta(DESKTOP_ID, &HashSet::new()).archived);
    }
}
