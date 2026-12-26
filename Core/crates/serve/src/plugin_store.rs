//! The installed plugin-package store the Studio routes drive
//! (`docs/PLUGIN_PACKAGES.md` § Studio HTTP routes).
//!
//! The config side ([`reasonix_config::plugin_install`]) owns what a package
//! root means; this module owns the write side: a plan that writes nothing, an
//! apply that copies through a same-filesystem staging directory and publishes
//! it with one rename, the `<home>/plugin-packages.json` entry that becomes the
//! registry, the enable/disable flip, and removal.
//!
//! Path safety is the load-bearing part. Every package root and every manifest
//! resource root is proven inside `<home>/plugins` after canonicalization, and
//! a symlink is refused rather than followed — in a root, in a resource root,
//! anywhere in the tree being copied, and in the recorded root a remove acts
//! on.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use reasonix_config::plugin_install::{
    InstalledPluginEntry, InstalledState, PackageManifestError, PackageManifestView,
    installed_state_path, load_installed_state, read_package_manifest,
};

use crate::refuse::{
    MISSING_FIELD, PLUGIN_BAD_NAME, PLUGIN_HOME_UNRESOLVED, PLUGIN_INSTALL_FAILED,
    PLUGIN_MANIFEST_INVALID, PLUGIN_MANIFEST_MISSING, PLUGIN_NAME_EXISTS, PLUGIN_PACKAGE_INVALID,
    PLUGIN_PACKAGE_TOO_LARGE, PLUGIN_PLAN_MISMATCH, PLUGIN_REMOVE_FAILED, PLUGIN_SOURCE_UNREADABLE,
    PLUGIN_SOURCE_UNSUPPORTED, PLUGIN_STATE_UNREADABLE, PLUGIN_TARGET_EXISTS, PLUGIN_UNSAFE_PATH,
};

/// The directory a package root lives under, beneath the Reasonix home.
const PLUGINS_DIR: &str = "plugins";

/// The copy budget a package may spend (`docs/PLUGIN_PACKAGES.md`: 256 MiB).
const PACKAGE_BUDGET_BYTES: u64 = 256 << 20;

/// How deep a package tree may nest before it is refused as malformed.
const MAX_PACKAGE_DEPTH: usize = 64;

/// The extension reload a package mutation triggers. `POST /extensions/reload`
/// calls the same seam, so a mutation's note and the verb's refusal cannot
/// disagree; until a host names one, a mutation reports that the running session
/// was not rebuilt instead of pretending it was.
pub trait ExtensionsReload: Send + Sync {
    /// Rebuilds the extension runtime from what is on disk now.
    fn reload(&self) -> Result<(), ExtensionsReloadError>;
}

impl<F> ExtensionsReload for F
where
    F: Fn() -> Result<(), ExtensionsReloadError> + Send + Sync,
{
    fn reload(&self) -> Result<(), ExtensionsReloadError> {
        self()
    }
}

/// Why a reload refused, as the boundary states it: a variant the caller can act
/// on, never a sentence it has to read.
#[derive(Debug, PartialEq, Eq)]
pub enum ExtensionsReloadError {
    /// Active work or a background job holds the runtime (Go `busyErr`).
    Busy,
    /// The installed state would not read back, so nothing was reloaded.
    Unreadable,
    /// This host named no reloader, so no reload is answerable.
    Unwired,
}

impl ExtensionsReloadError {
    /// What the plugin mutation routes report in `reloadError` — the same bytes
    /// the seam carried before the identity was typed.
    pub fn note(&self) -> &'static str {
        match self {
            Self::Busy => crate::refuse::BUSY_RELOAD_EXTENSIONS,
            Self::Unreadable => crate::refuse::PLUGIN_STATE_UNREADABLE,
            Self::Unwired => {
                "the extension reload seam is not wired in this build; restart the app to load the change"
            }
        }
    }
}

/// What an install asks for (port/plugin.ts `PluginInstallRequest`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PluginInstallRequest {
    /// The local package folder to install.
    pub source: String,
    /// An install name overriding the manifest's.
    pub name: String,
    /// Replace an installed package of the same name.
    pub replace: bool,
    /// The plan the user just read, echoed back by an apply.
    pub plan_id: String,
}

/// One installed package as `GET /plugins` reports it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginPackageView {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub manifest_kind: String,
    pub enabled: bool,
    pub status: String,
    pub root: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One step of an install plan (port/plugin.ts `PluginAction`).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginActionView {
    pub kind: String,
    pub action: String,
    pub status: String,
    pub risk_level: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub risk_reasons: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub manifest_kind: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_count: Option<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_count: Option<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_count: Option<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub next: String,
}

/// The plan's real tally per kind (port/plugin.ts `PluginPlan.kinds`).
#[derive(Debug, Clone, Serialize)]
pub struct PluginKinds {
    pub skill: usize,
    pub mcp: usize,
    pub plugin: usize,
}

/// What plan, install, and remove answer (port/plugin.ts `PluginPlan`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginPlanView {
    pub ok: bool,
    pub status: String,
    pub applied: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub plan_id: String,
    pub actions: Vec<PluginActionView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub next: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kinds: Option<PluginKinds>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reload_error: Option<String>,
}

/// A typed refusal from the store, mapped onto the refusal envelope by the
/// route layer. The variant is the identity; the message is for the reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginError {
    MissingSource,
    SourceUnsupported { source: String },
    SourceUnreadable { source: String, detail: String },
    BadName { name: String },
    ManifestMissing { root: String },
    ManifestInvalid { root: String, detail: String },
    UnsafePath { path: String, detail: String },
    PackageInvalid { detail: String },
    PackageTooLarge { bytes: u64 },
    StateUnreadable { path: String, detail: String },
    HomeUnresolved,
    NotFound { name: String },
    PlanMismatch { planned: String, current: String },
    InstallFailed { detail: String },
    RemoveFailed { detail: String },
}

impl PluginError {
    /// The fixed wire code the caller branches on.
    pub fn code(&self) -> &'static str {
        match self {
            Self::MissingSource => MISSING_FIELD,
            Self::SourceUnsupported { .. } => PLUGIN_SOURCE_UNSUPPORTED,
            Self::SourceUnreadable { .. } => PLUGIN_SOURCE_UNREADABLE,
            Self::BadName { .. } => PLUGIN_BAD_NAME,
            Self::ManifestMissing { .. } => PLUGIN_MANIFEST_MISSING,
            Self::ManifestInvalid { .. } => PLUGIN_MANIFEST_INVALID,
            Self::UnsafePath { .. } => PLUGIN_UNSAFE_PATH,
            Self::PackageInvalid { .. } => PLUGIN_PACKAGE_INVALID,
            Self::PackageTooLarge { .. } => PLUGIN_PACKAGE_TOO_LARGE,
            Self::StateUnreadable { .. } => PLUGIN_STATE_UNREADABLE,
            Self::HomeUnresolved => PLUGIN_HOME_UNRESOLVED,
            Self::NotFound { .. } => crate::refuse::NOT_FOUND,
            Self::PlanMismatch { .. } => PLUGIN_PLAN_MISMATCH,
            Self::InstallFailed { .. } => PLUGIN_INSTALL_FAILED,
            Self::RemoveFailed { .. } => PLUGIN_REMOVE_FAILED,
        }
    }

    /// The status the envelope rides.
    pub fn status(&self) -> StatusCode {
        match self {
            Self::MissingSource
            | Self::SourceUnsupported { .. }
            | Self::SourceUnreadable { .. }
            | Self::BadName { .. }
            | Self::UnsafePath { .. }
            | Self::PackageInvalid { .. } => StatusCode::BAD_REQUEST,
            Self::ManifestMissing { .. } | Self::ManifestInvalid { .. } => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            Self::PackageTooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            Self::StateUnreadable { .. } | Self::HomeUnresolved => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
            Self::NotFound { .. } => StatusCode::NOT_FOUND,
            Self::PlanMismatch { .. } => StatusCode::CONFLICT,
            Self::InstallFailed { .. } | Self::RemoveFailed { .. } => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        }
    }

    /// The English fallback sentence, already naming the path or field.
    pub fn message(&self) -> String {
        match self {
            Self::MissingSource => "missing source".to_owned(),
            Self::SourceUnsupported { source } => {
                format!("{source} is not a local package folder; this build installs folders only")
            }
            Self::SourceUnreadable { source, detail } => format!("{source}: {detail}"),
            Self::BadName { name } => format!("{name:?} is not a usable package name"),
            Self::ManifestMissing { root } => {
                format!("package root {root} carries no readable manifest; reinstall the package")
            }
            Self::ManifestInvalid { root, detail } => format!("{root}: {detail}"),
            Self::UnsafePath { path, detail } => format!("{path}: {detail}"),
            Self::PackageInvalid { detail } => detail.clone(),
            Self::PackageTooLarge { bytes } => format!(
                "the package is {bytes} bytes; the copy budget is {PACKAGE_BUDGET_BYTES} bytes"
            ),
            Self::StateUnreadable { path, detail } => format!("{path}: {detail}"),
            Self::HomeUnresolved => {
                "the Reasonix home is unresolved; plugin packages cannot be read or written"
                    .to_owned()
            }
            Self::NotFound { name } => format!("no plugin named {name}"),
            Self::PlanMismatch { planned, current } => format!(
                "the package changed since the plan was read (planned {planned}, now {current}); plan again"
            ),
            Self::InstallFailed { detail } | Self::RemoveFailed { detail } => detail.clone(),
        }
    }

    /// The params a frontend needs to say this without the sentence.
    pub fn params(&self) -> Vec<(&'static str, Value)> {
        match self {
            Self::MissingSource => vec![("field", json!("source"))],
            Self::SourceUnsupported { source } => vec![("source", json!(source))],
            Self::SourceUnreadable { source, detail } => {
                vec![("source", json!(source)), ("detail", json!(detail))]
            }
            Self::BadName { name } => vec![("name", json!(name))],
            Self::ManifestMissing { root } => vec![("root", json!(root))],
            Self::ManifestInvalid { root, detail } => {
                vec![("root", json!(root)), ("detail", json!(detail))]
            }
            Self::UnsafePath { path, detail } => {
                vec![("path", json!(path)), ("detail", json!(detail))]
            }
            Self::PackageInvalid { detail } => vec![("detail", json!(detail))],
            Self::PackageTooLarge { bytes } => vec![
                ("bytes", json!(bytes)),
                ("limit", json!(PACKAGE_BUDGET_BYTES)),
            ],
            Self::StateUnreadable { path, detail } => {
                vec![("path", json!(path)), ("detail", json!(detail))]
            }
            Self::HomeUnresolved => Vec::new(),
            Self::NotFound { name } => vec![("kind", json!("plugin")), ("name", json!(name))],
            Self::PlanMismatch { planned, current } => {
                vec![("planned", json!(planned)), ("current", json!(current))]
            }
            Self::InstallFailed { detail } | Self::RemoveFailed { detail } => {
                vec![("detail", json!(detail))]
            }
        }
    }
}

/// The installed package registry plus the reload seam a mutation triggers.
pub struct PluginRuntime {
    home: PathBuf,
    reload: Option<Arc<dyn ExtensionsReload>>,
    write_lock: Mutex<()>,
}

impl PluginRuntime {
    /// A store beneath `home`; `reload` is the seam a mutation calls.
    pub fn new(home: PathBuf, reload: Option<Arc<dyn ExtensionsReload>>) -> Self {
        Self {
            home: resolved_home(&home),
            reload,
            write_lock: Mutex::new(()),
        }
    }

    /// The home this store reads and writes.
    pub fn home(&self) -> &Path {
        &self.home
    }

    fn plugins_root(&self) -> PathBuf {
        self.home.join(PLUGINS_DIR)
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.write_lock
            .lock()
            .unwrap_or_else(|err| err.into_inner())
    }

    /// The reload the explicit verb spends: the bound seam's own outcome, typed.
    pub fn reload_extensions(&self) -> Result<(), ExtensionsReloadError> {
        match &self.reload {
            Some(seam) => seam.reload(),
            None => Err(ExtensionsReloadError::Unwired),
        }
    }

    fn reload_note(&self) -> Option<String> {
        self.reload_extensions()
            .err()
            .map(|err| err.note().to_owned())
    }

    /// The installed packages, sorted by name then root.
    pub fn list(&self) -> Result<Vec<PluginPackageView>, PluginError> {
        if self.home.as_os_str().is_empty() {
            return Ok(Vec::new());
        }
        let state = self.load_state()?;
        let mut views: Vec<PluginPackageView> = state
            .plugins
            .iter()
            .map(|entry| self.package_view(entry))
            .collect();
        views.sort_by(|left, right| {
            left.name
                .cmp(&right.name)
                .then_with(|| left.root.cmp(&right.root))
        });
        Ok(views)
    }

    /// Reads a source and answers the plan. Writes nothing.
    pub fn plan(&self, request: &PluginInstallRequest) -> Result<PluginPlanView, PluginError> {
        let plan = self.build_plan(request)?;
        Ok(self.planned_view(&plan))
    }

    /// Applies the fresh plan: copy, publish by rename, record the entry.
    pub fn install(&self, request: &PluginInstallRequest) -> Result<PluginPlanView, PluginError> {
        let _guard = self.guard();
        let plan = self.build_plan(request)?;
        let echoed = request.plan_id.trim();
        if !echoed.is_empty() && echoed != plan.plan_id {
            return Err(PluginError::PlanMismatch {
                planned: echoed.to_owned(),
                current: plan.plan_id.clone(),
            });
        }
        if plan.conflict.is_some() {
            return Ok(self.planned_view(&plan));
        }
        self.apply(&plan)?;
        let reload_error = self.reload_note();
        Ok(self.done_view(&plan, reload_error))
    }

    /// Flips a registry entry's enabled bit and reports a failed reload.
    pub fn set_enabled(&self, name: &str, enabled: bool) -> Result<Option<String>, PluginError> {
        let _guard = self.guard();
        let name = name.trim();
        if name.is_empty() {
            return Err(PluginError::BadName {
                name: name.to_owned(),
            });
        }
        let mut state = self.load_state()?;
        let Some(entry) = state
            .plugins
            .iter_mut()
            .find(|entry| entry.name.trim() == name)
        else {
            return Err(PluginError::NotFound {
                name: name.to_owned(),
            });
        };
        entry.enabled = enabled;
        entry.status = status_for(enabled).to_owned();
        self.write_state(&state)?;
        Ok(self.reload_note())
    }

    /// Removes the registry entry and the active copy, after proving the copy
    /// is a real directory inside the plugin store.
    pub fn remove(&self, name: &str) -> Result<PluginPlanView, PluginError> {
        let _guard = self.guard();
        let name = name.trim();
        if name.is_empty() {
            return Err(PluginError::BadName {
                name: name.to_owned(),
            });
        }
        let mut state = self.load_state()?;
        let Some(index) = state
            .plugins
            .iter()
            .position(|entry| entry.name.trim() == name)
        else {
            return Err(PluginError::NotFound {
                name: name.to_owned(),
            });
        };
        let root = self.prove_installed_root(&self.resolve_entry_root(&state.plugins[index]))?;
        if root.exists() {
            fs::remove_dir_all(&root).map_err(|err| PluginError::RemoveFailed {
                detail: format!("remove {}: {err}", root.display()),
            })?;
        }
        state.plugins.remove(index);
        self.write_state(&state)?;
        let reload_error = self.reload_note();
        Ok(self.removed_view(name, &root, reload_error))
    }

    /// The environment and header keys an exported archive would not carry.
    pub fn export_required_env(&self, name: &str) -> Result<Vec<String>, PluginError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(PluginError::BadName {
                name: name.to_owned(),
            });
        }
        let state = self.load_state()?;
        let Some(entry) = state.plugins.iter().find(|entry| entry.name.trim() == name) else {
            return Err(PluginError::NotFound {
                name: name.to_owned(),
            });
        };
        let root = self.prove_installed_root(&self.resolve_entry_root(entry))?;
        if !root.is_dir() {
            return Err(PluginError::ManifestMissing {
                root: root.display().to_string(),
            });
        }
        let manifest = read_package_manifest(&root).map_err(manifest_error)?;
        Ok(manifest.required_env)
    }

    fn package_view(&self, entry: &InstalledPluginEntry) -> PluginPackageView {
        let root = self.resolve_entry_root(entry);
        let mut view = PluginPackageView {
            name: entry.name.trim().to_owned(),
            version: entry.version.trim().to_owned(),
            description: entry.description.trim().to_owned(),
            manifest_kind: entry.manifest_kind.trim().to_owned(),
            enabled: entry.enabled,
            status: status_for(entry.enabled).to_owned(),
            root: root.display().to_string(),
            warnings: Vec::new(),
            error: None,
        };
        if !entry.status.trim().is_empty() {
            view.status = entry.status.trim().to_owned();
        }
        let real = match self.prove_installed_root(&root) {
            Ok(real) => real,
            Err(err) => {
                view.status = "invalid".to_owned();
                view.error = Some(err.message());
                return view;
            }
        };
        if !real.is_dir() {
            view.status = "invalid".to_owned();
            view.error = Some(format!(
                "package root {} is missing; reinstall or remove the package",
                real.display()
            ));
            return view;
        }
        match read_package_manifest(&real) {
            Ok(manifest) => {
                if view.version.is_empty() {
                    view.version = manifest.version.trim().to_owned();
                }
                if view.description.is_empty() {
                    view.description = manifest.description.trim().to_owned();
                }
                if view.manifest_kind.is_empty() {
                    view.manifest_kind = manifest.manifest_kind.clone();
                }
                if !manifest.name.trim().is_empty() && manifest.name.trim() != view.name {
                    view.warnings.push(format!(
                        "manifest names the package {:?} but the install state registered it as {:?}",
                        manifest.name.trim(),
                        view.name
                    ));
                }
                view.warnings.extend(manifest.warnings);
            }
            Err(err) => view.error = Some(err.to_string()),
        }
        view
    }

    fn resolve_entry_root(&self, entry: &InstalledPluginEntry) -> PathBuf {
        let root = Path::new(entry.root.trim());
        if root.is_absolute() {
            root.to_path_buf()
        } else {
            self.home.join(root)
        }
    }

    fn load_state(&self) -> Result<InstalledState, PluginError> {
        if self.home.as_os_str().is_empty() {
            return Err(PluginError::HomeUnresolved);
        }
        let path = installed_state_path(&self.home);
        let state =
            load_installed_state(&self.home).map_err(|err| PluginError::StateUnreadable {
                path: path.display().to_string(),
                detail: err.to_string(),
            })?;
        if state.version > 1 {
            return Err(PluginError::StateUnreadable {
                path: path.display().to_string(),
                detail: format!(
                    "install state version {} is newer than this build writes",
                    state.version
                ),
            });
        }
        Ok(state)
    }

    fn write_state(&self, state: &InstalledState) -> Result<(), PluginError> {
        let path = installed_state_path(&self.home);
        let mut body =
            serde_json::to_vec_pretty(state).map_err(|err| PluginError::StateUnreadable {
                path: path.display().to_string(),
                detail: err.to_string(),
            })?;
        body.push(b'\n');
        if let Err(err) = fs::create_dir_all(&self.home) {
            return Err(PluginError::StateUnreadable {
                path: path.display().to_string(),
                detail: err.to_string(),
            });
        }
        reasonix_core::fileutil::atomic_write_file_strict(&path, &body, 0o644).map_err(|err| {
            PluginError::StateUnreadable {
                path: path.display().to_string(),
                detail: err.to_string(),
            }
        })
    }

    fn build_plan(&self, request: &PluginInstallRequest) -> Result<Plan, PluginError> {
        if self.home.as_os_str().is_empty() {
            return Err(PluginError::HomeUnresolved);
        }
        let source = request.source.trim().to_owned();
        if source.is_empty() {
            return Err(PluginError::MissingSource);
        }
        if looks_remote(&source) {
            return Err(PluginError::SourceUnsupported { source });
        }
        let source_root = canonical_source(&source)?;
        let manifest = read_package_manifest(&source_root).map_err(manifest_error)?;
        validate_resource_roots(&source_root, &manifest)?;
        let scan = scan_package(&source_root)?;
        let name = if request.name.trim().is_empty() {
            manifest.name.trim().to_owned()
        } else {
            request.name.trim().to_owned()
        };
        validate_name(&name)?;
        let state = self.load_state()?;
        let existing = state.plugins.iter().find(|entry| entry.name.trim() == name);
        let (target_name, generation, action) = self.target_for(&name, existing, request.replace);
        let target = self.plugins_root().join(&target_name);
        let conflict = self.plan_conflict(&name, existing, &target, request.replace);
        let plan_id = plan_id_of(&source_root, &name, &manifest, &scan);
        Ok(Plan {
            source,
            source_root,
            name,
            version: manifest.version.trim().to_owned(),
            description: manifest.description.trim().to_owned(),
            manifest_kind: manifest.manifest_kind.clone(),
            target_name,
            target,
            generation,
            action,
            scan,
            skills: manifest.skills.clone(),
            agents: manifest.agents.clone(),
            commands: manifest.commands.clone(),
            mcp_servers: manifest.mcp_servers.len(),
            has_runtime: manifest.has_runtime,
            warnings: manifest.warnings.clone(),
            plan_id,
            conflict,
        })
    }

    fn target_for(
        &self,
        name: &str,
        existing: Option<&InstalledPluginEntry>,
        replace: bool,
    ) -> (String, u64, &'static str) {
        if !replace {
            return (name.to_owned(), 1, "install");
        }
        match existing {
            Some(entry) => {
                let generation = entry.generation.saturating_add(1).max(1);
                (format!("{name}-g{generation}"), generation, "update")
            }
            None if self.plugins_root().join(name).exists() => (format!("{name}-g1"), 1, "install"),
            None => (name.to_owned(), 1, "install"),
        }
    }

    fn plan_conflict(
        &self,
        name: &str,
        existing: Option<&InstalledPluginEntry>,
        target: &Path,
        replace: bool,
    ) -> Option<Conflict> {
        if !replace {
            if existing.is_some() {
                return Some(Conflict {
                    code: PLUGIN_NAME_EXISTS,
                    message: format!("a plugin named {name} is already installed"),
                    next: "set replace to update it, or remove it first".to_owned(),
                });
            }
            if target.exists() {
                return Some(target_conflict(target));
            }
            return None;
        }
        if target.exists() {
            return Some(target_conflict(target));
        }
        None
    }

    fn apply(&self, plan: &Plan) -> Result<(), PluginError> {
        self.verify_plugins_root()?;
        let root = self.plugins_root();
        fs::create_dir_all(&root).map_err(|err| PluginError::InstallFailed {
            detail: format!("create {}: {err}", root.display()),
        })?;
        let fence = canonical(&root).map_err(|err| PluginError::InstallFailed {
            detail: format!("resolve {}: {err}", root.display()),
        })?;
        if plan.target_name.is_empty()
            || plan.target_name.contains(['/', '\\'])
            || plan.target_name == "."
            || plan.target_name == ".."
        {
            return Err(PluginError::UnsafePath {
                path: plan.target_name.clone(),
                detail: "the publish name is not one directory segment".to_owned(),
            });
        }
        let target = fence.join(&plan.target_name);
        if target.exists() {
            return Err(PluginError::InstallFailed {
                detail: format!(
                    "{} appeared after the plan was read; plan again",
                    target.display()
                ),
            });
        }
        let staging = root.join(format!(".{}.staging-{}", plan.name, nonce()));
        let outcome = self.publish(plan, &staging, &target);
        if outcome.is_err() {
            discard(&staging);
        }
        outcome
    }

    fn publish(&self, plan: &Plan, staging: &Path, target: &Path) -> Result<(), PluginError> {
        copy_tree(&plan.source_root, &plan.scan, staging)?;
        let staged = read_package_manifest(staging).map_err(manifest_error)?;
        validate_resource_roots(staging, &staged)?;
        let staged_scan = scan_package(staging)?;
        if !same_scan(&plan.scan, &staged_scan) {
            return Err(PluginError::InstallFailed {
                detail: "the copied package does not match the planned content; plan again"
                    .to_owned(),
            });
        }
        fs::rename(staging, target).map_err(|err| PluginError::InstallFailed {
            detail: format!("publish {}: {err}", target.display()),
        })?;
        let mut state = match self.load_state() {
            Ok(state) => state,
            Err(err) => {
                discard(target);
                return Err(err);
            }
        };
        state.version = 1;
        state.plugins.retain(|entry| entry.name.trim() != plan.name);
        state.plugins.push(InstalledPluginEntry {
            name: plan.name.clone(),
            root: recorded_root(&self.home, target),
            version: plan.version.clone(),
            description: plan.description.clone(),
            enabled: true,
            manifest_kind: plan.manifest_kind.clone(),
            status: "active".to_owned(),
            generation: plan.generation,
        });
        state.plugins.sort_by(|left, right| {
            left.name
                .cmp(&right.name)
                .then_with(|| left.root.cmp(&right.root))
        });
        if let Err(err) = self.write_state(&state) {
            discard(target);
            return Err(err);
        }
        Ok(())
    }

    /// The store's own directory must be a real directory: a linked plugin
    /// directory would publish roots outside the home the state names them in.
    fn verify_plugins_root(&self) -> Result<(), PluginError> {
        let root = self.plugins_root();
        match fs::symlink_metadata(&root) {
            Ok(meta) if meta.file_type().is_symlink() => Err(PluginError::UnsafePath {
                path: root.display().to_string(),
                detail: "the plugin directory is a symlink".to_owned(),
            }),
            Ok(_) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(PluginError::UnsafePath {
                path: root.display().to_string(),
                detail: err.to_string(),
            }),
        }
    }

    fn prove_installed_root(&self, root: &Path) -> Result<PathBuf, PluginError> {
        if self.home.as_os_str().is_empty() {
            return Err(PluginError::HomeUnresolved);
        }
        self.verify_plugins_root()?;
        let plugins_root = self.plugins_root();
        if root == plugins_root || !reasonix_core::pathguard::lexical_within(&plugins_root, root) {
            return Err(PluginError::UnsafePath {
                path: root.display().to_string(),
                detail: "the package root is not inside the plugin directory".to_owned(),
            });
        }
        let meta = match fs::symlink_metadata(root) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(root.to_path_buf()),
            Err(err) => {
                return Err(PluginError::UnsafePath {
                    path: root.display().to_string(),
                    detail: err.to_string(),
                });
            }
        };
        if meta.file_type().is_symlink() {
            return Err(PluginError::UnsafePath {
                path: root.display().to_string(),
                detail: "the package root is a symlink".to_owned(),
            });
        }
        let real_root = canonical(root).map_err(|err| PluginError::UnsafePath {
            path: root.display().to_string(),
            detail: err.to_string(),
        })?;
        let real_plugins = canonical(&plugins_root).map_err(|err| PluginError::UnsafePath {
            path: plugins_root.display().to_string(),
            detail: err.to_string(),
        })?;
        if real_root == real_plugins
            || !reasonix_core::pathguard::lexical_within(&real_plugins, &real_root)
        {
            return Err(PluginError::UnsafePath {
                path: root.display().to_string(),
                detail: "the package root resolves outside the plugin directory".to_owned(),
            });
        }
        Ok(real_root)
    }

    fn planned_view(&self, plan: &Plan) -> PluginPlanView {
        let mut action = plan.action_view(if plan.conflict.is_some() {
            "blocked"
        } else {
            "planned"
        });
        if let Some(conflict) = &plan.conflict {
            action.error = Some(conflict.message.clone());
            action.error_code = Some(conflict.code.to_owned());
            action.next = conflict.next.clone();
        }
        PluginPlanView {
            ok: plan.conflict.is_none(),
            status: if plan.conflict.is_some() {
                "blocked"
            } else {
                "planned"
            }
            .to_owned(),
            applied: false,
            source: plan.source.clone(),
            plan_id: plan.plan_id.clone(),
            actions: vec![action],
            warnings: plan.warnings.clone(),
            error: plan
                .conflict
                .as_ref()
                .map(|conflict| conflict.message.clone()),
            next: plan
                .conflict
                .as_ref()
                .map(|conflict| conflict.next.clone())
                .unwrap_or_default(),
            kinds: Some(plan.kinds()),
            reload_error: None,
        }
    }

    fn done_view(&self, plan: &Plan, reload_error: Option<String>) -> PluginPlanView {
        PluginPlanView {
            ok: true,
            status: "done".to_owned(),
            applied: true,
            source: plan.source.clone(),
            plan_id: plan.plan_id.clone(),
            actions: vec![plan.action_view("done")],
            warnings: plan.warnings.clone(),
            error: None,
            next: String::new(),
            kinds: Some(plan.kinds()),
            reload_error,
        }
    }

    fn removed_view(
        &self,
        name: &str,
        root: &Path,
        reload_error: Option<String>,
    ) -> PluginPlanView {
        let warnings = retained_copies(root);
        PluginPlanView {
            ok: true,
            status: "done".to_owned(),
            applied: true,
            source: String::new(),
            plan_id: String::new(),
            actions: vec![PluginActionView {
                kind: "plugin".to_owned(),
                action: "remove".to_owned(),
                status: "done".to_owned(),
                risk_level: "low".to_owned(),
                name: name.to_owned(),
                target: root.display().to_string(),
                warnings: warnings.clone(),
                ..PluginActionView::default()
            }],
            warnings,
            error: None,
            next: String::new(),
            kinds: None,
            reload_error,
        }
    }
}

/// The parts one plan is built from; nothing here has touched the disk.
struct Plan {
    source: String,
    source_root: PathBuf,
    name: String,
    version: String,
    description: String,
    manifest_kind: String,
    target_name: String,
    target: PathBuf,
    generation: u64,
    action: &'static str,
    scan: PackageScan,
    skills: Vec<String>,
    agents: Vec<String>,
    commands: Vec<String>,
    mcp_servers: usize,
    has_runtime: bool,
    warnings: Vec<String>,
    plan_id: String,
    conflict: Option<Conflict>,
}

impl Plan {
    fn action_view(&self, status: &str) -> PluginActionView {
        let skills = contribution_names(&self.scan, &self.skills, Contribution::Skill);
        let agents = contribution_names(&self.scan, &self.agents, Contribution::Document);
        let commands = contribution_names(&self.scan, &self.commands, Contribution::Document);
        PluginActionView {
            kind: "plugin".to_owned(),
            action: self.action.to_owned(),
            status: status.to_owned(),
            risk_level: if self.has_runtime { "high" } else { "low" }.to_owned(),
            risk_reasons: if self.has_runtime {
                vec!["the package ships a runtime process that runs with full trust".to_owned()]
            } else {
                Vec::new()
            },
            name: self.name.clone(),
            source: self.source.clone(),
            target: self.target.display().to_string(),
            version: self.version.clone(),
            manifest_kind: self.manifest_kind.clone(),
            skills: skills.clone(),
            skill_count: count_of(skills.len()),
            agents: agents.clone(),
            agent_count: count_of(agents.len()),
            commands: commands.clone(),
            command_count: count_of(commands.len()),
            warnings: self.warnings.clone(),
            ..PluginActionView::default()
        }
    }

    fn kinds(&self) -> PluginKinds {
        PluginKinds {
            skill: contribution_names(&self.scan, &self.skills, Contribution::Skill).len(),
            mcp: self.mcp_servers,
            plugin: 1,
        }
    }
}

/// A blocked plan's identity: the code, the sentence, and what to do next.
struct Conflict {
    code: &'static str,
    message: String,
    next: String,
}

fn target_conflict(target: &Path) -> Conflict {
    Conflict {
        code: PLUGIN_TARGET_EXISTS,
        message: format!("{} already exists", target.display()),
        next: "remove that folder or install under another name".to_owned(),
    }
}

/// One directory and one file of a scanned package, in plan order.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct PackageScan {
    dirs: Vec<String>,
    files: Vec<ScannedFile>,
    total_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ScannedFile {
    rel: String,
    len: u64,
    digest: [u8; 32],
}

fn status_for(enabled: bool) -> &'static str {
    if enabled { "active" } else { "disabled" }
}

fn count_of(count: usize) -> Option<usize> {
    (count > 0).then_some(count)
}

fn looks_remote(source: &str) -> bool {
    source.contains("://") || source.starts_with("git:") || source.starts_with("github:")
}

fn manifest_error(err: PackageManifestError) -> PluginError {
    match err {
        PackageManifestError::Missing { root } => PluginError::ManifestMissing { root },
        PackageManifestError::Invalid { root, message } => PluginError::ManifestInvalid {
            root,
            detail: message,
        },
    }
}

fn canonical_source(source: &str) -> Result<PathBuf, PluginError> {
    let path = Path::new(source);
    let meta = fs::symlink_metadata(path).map_err(|err| PluginError::SourceUnreadable {
        source: source.to_owned(),
        detail: err.to_string(),
    })?;
    if meta.file_type().is_symlink() {
        return Err(PluginError::UnsafePath {
            path: source.to_owned(),
            detail: "the install source is a symlink".to_owned(),
        });
    }
    if !meta.is_dir() {
        return Err(PluginError::SourceUnreadable {
            source: source.to_owned(),
            detail: "not a directory".to_owned(),
        });
    }
    canonical(path).map_err(|err| PluginError::SourceUnreadable {
        source: source.to_owned(),
        detail: err.to_string(),
    })
}

fn validate_name(name: &str) -> Result<(), PluginError> {
    let bad = name.is_empty()
        || name == "."
        || name == ".."
        || name.len() > 128
        || name.ends_with(['.', ' '])
        || name.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        || is_windows_reserved(name);
    if bad {
        return Err(PluginError::BadName {
            name: name.to_owned(),
        });
    }
    Ok(())
}

fn is_windows_reserved(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    stem.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.as_bytes()[3].is_ascii_digit()
        && stem.as_bytes()[3] != b'0'
}

fn validate_resource_roots(root: &Path, manifest: &PackageManifestView) -> Result<(), PluginError> {
    let real_root = canonical(root).map_err(|err| PluginError::UnsafePath {
        path: root.display().to_string(),
        detail: err.to_string(),
    })?;
    for (field, declared) in [
        ("skills", &manifest.skills),
        ("agents", &manifest.agents),
        ("commands", &manifest.commands),
    ] {
        for raw in declared {
            validate_resource_root(&real_root, field, raw)?;
        }
    }
    Ok(())
}

fn validate_resource_root(root: &Path, field: &str, raw: &str) -> Result<(), PluginError> {
    let relative = raw
        .trim()
        .trim_start_matches("./")
        .trim_start_matches(".\\")
        .trim_end_matches(['/', '\\']);
    if relative.is_empty() {
        return Ok(());
    }
    let label = format!("{field} root {raw:?}");
    let candidate = Path::new(relative);
    if candidate.is_absolute() {
        return Err(PluginError::UnsafePath {
            path: label,
            detail: "an absolute resource root leaves the package".to_owned(),
        });
    }
    let joined = root.join(candidate);
    if !reasonix_core::pathguard::lexical_within(root, &joined) {
        return Err(PluginError::UnsafePath {
            path: label,
            detail: "the resource root leaves the package".to_owned(),
        });
    }
    let meta = match fs::symlink_metadata(&joined) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(PluginError::UnsafePath {
                path: label,
                detail: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() {
        return Err(PluginError::UnsafePath {
            path: label,
            detail: "the resource root is a symlink".to_owned(),
        });
    }
    let real = canonical(&joined).map_err(|err| PluginError::UnsafePath {
        path: label.clone(),
        detail: err.to_string(),
    })?;
    if !reasonix_core::pathguard::lexical_within(root, &real) {
        return Err(PluginError::UnsafePath {
            path: label,
            detail: "the resource root resolves outside the package".to_owned(),
        });
    }
    Ok(())
}

fn scan_package(root: &Path) -> Result<PackageScan, PluginError> {
    let mut scan = PackageScan::default();
    let mut stack = vec![(root.to_path_buf(), String::new(), 0usize)];
    while let Some((dir, rel, depth)) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|err| PluginError::SourceUnreadable {
            source: dir.display().to_string(),
            detail: err.to_string(),
        })?;
        let mut paths = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| PluginError::SourceUnreadable {
                source: dir.display().to_string(),
                detail: err.to_string(),
            })?;
            paths.push(entry.path());
        }
        paths.sort();
        for path in paths {
            let meta =
                fs::symlink_metadata(&path).map_err(|err| PluginError::SourceUnreadable {
                    source: path.display().to_string(),
                    detail: err.to_string(),
                })?;
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                return Err(PluginError::PackageInvalid {
                    detail: format!("{}: the file name is not UTF-8", path.display()),
                });
            };
            let child = if rel.is_empty() {
                name.to_owned()
            } else {
                format!("{rel}/{name}")
            };
            let kind = meta.file_type();
            if kind.is_symlink() {
                return Err(PluginError::UnsafePath {
                    path: path.display().to_string(),
                    detail: "a package may not contain symlinks".to_owned(),
                });
            }
            if kind.is_dir() {
                if depth + 1 > MAX_PACKAGE_DEPTH {
                    return Err(PluginError::PackageInvalid {
                        detail: format!(
                            "{child}: the package nests deeper than {MAX_PACKAGE_DEPTH} directories"
                        ),
                    });
                }
                scan.dirs.push(child.clone());
                stack.push((path, child, depth + 1));
            } else if kind.is_file() {
                let (digest, len) =
                    digest_file(&path).map_err(|err| PluginError::SourceUnreadable {
                        source: path.display().to_string(),
                        detail: err.to_string(),
                    })?;
                scan.total_bytes = scan.total_bytes.saturating_add(len);
                if scan.total_bytes > PACKAGE_BUDGET_BYTES {
                    return Err(PluginError::PackageTooLarge {
                        bytes: scan.total_bytes,
                    });
                }
                scan.files.push(ScannedFile {
                    rel: child,
                    len,
                    digest,
                });
            } else {
                return Err(PluginError::PackageInvalid {
                    detail: format!("{child}: unsupported file type"),
                });
            }
        }
    }
    scan.dirs.sort();
    scan.files.sort_by(|left, right| left.rel.cmp(&right.rel));
    Ok(scan)
}

fn copy_tree(source: &Path, scan: &PackageScan, staging: &Path) -> Result<(), PluginError> {
    fs::create_dir_all(staging).map_err(install_failed)?;
    for dir in &scan.dirs {
        fs::create_dir_all(staging.join(rel_path(dir))).map_err(install_failed)?;
    }
    for file in &scan.files {
        let from = source.join(rel_path(&file.rel));
        let to = staging.join(rel_path(&file.rel));
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(install_failed)?;
        }
        let meta = fs::symlink_metadata(&from).map_err(|err| PluginError::InstallFailed {
            detail: format!("{}: {err}", from.display()),
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(PluginError::UnsafePath {
                path: from.display().to_string(),
                detail: "the package changed while it was copied".to_owned(),
            });
        }
        fs::copy(&from, &to).map_err(install_failed)?;
        let (digest, len) = digest_file(&to).map_err(install_failed)?;
        if len != file.len || digest != file.digest {
            return Err(PluginError::InstallFailed {
                detail: format!(
                    "{} changed while the package was copied; plan again",
                    file.rel
                ),
            });
        }
    }
    Ok(())
}

fn install_failed(err: io::Error) -> PluginError {
    PluginError::InstallFailed {
        detail: err.to_string(),
    }
}

fn same_scan(left: &PackageScan, right: &PackageScan) -> bool {
    left.total_bytes == right.total_bytes && left.dirs == right.dirs && left.files == right.files
}

fn digest_file(path: &Path) -> io::Result<([u8; 32], u64)> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut len = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        len += read as u64;
    }
    Ok((hasher.finalize().into(), len))
}

fn plan_id_of(
    source_root: &Path,
    name: &str,
    manifest: &PackageManifestView,
    scan: &PackageScan,
) -> String {
    let mut hasher = Sha256::new();
    for part in [
        source_root.to_string_lossy().as_ref(),
        name,
        manifest.version.trim(),
        manifest.manifest_file.trim(),
    ] {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    hasher.update(scan.total_bytes.to_le_bytes());
    for dir in &scan.dirs {
        hasher.update(b"d");
        hasher.update(dir.as_bytes());
        hasher.update([0]);
    }
    for file in &scan.files {
        hasher.update(b"f");
        hasher.update(file.rel.as_bytes());
        hasher.update([0]);
        hasher.update(file.len.to_le_bytes());
        hasher.update(file.digest);
    }
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn rel_path(relative: &str) -> PathBuf {
    let mut path = PathBuf::new();
    for segment in relative.split('/') {
        path.push(segment);
    }
    path
}

fn recorded_root(home: &Path, target: &Path) -> String {
    let Ok(relative) = target.strip_prefix(home) else {
        return target.to_string_lossy().into_owned();
    };
    let parts: Vec<String> = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(segment) => Some(segment.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    parts.join("/")
}

/// What a declared resource root holds: skill folders, or `.md` documents.
#[derive(Clone, Copy)]
enum Contribution {
    Skill,
    Document,
}

/// The item names a declared root holds, read from the scanned tree. A skill
/// is a `SKILL.md` under the root and is named by its folder; an agent or
/// command is a `.md` file and is named by its stem.
fn contribution_names(scan: &PackageScan, declared: &[String], kind: Contribution) -> Vec<String> {
    let mut names = BTreeSet::new();
    for raw in declared {
        let root = declared_relative(raw);
        if root.is_empty() || Path::new(&root).is_absolute() {
            continue;
        }
        let prefix = format!("{root}/");
        for file in &scan.files {
            let Some(rest) = file.rel.strip_prefix(&prefix) else {
                continue;
            };
            match kind {
                Contribution::Skill => {
                    if rest == "SKILL.md" {
                        if let Some(name) = root.rsplit('/').next() {
                            names.insert(name.to_owned());
                        }
                    } else if let Some(parent) = rest.strip_suffix("/SKILL.md")
                        && let Some(name) = parent.rsplit('/').next()
                    {
                        names.insert(name.to_owned());
                    }
                }
                Contribution::Document => {
                    if let Some(stem) = rest.strip_suffix(".md")
                        && let Some(name) = stem.rsplit('/').next()
                        && !name.is_empty()
                    {
                        names.insert(name.to_owned());
                    }
                }
            }
        }
    }
    names.into_iter().collect()
}

/// A manifest root as the scan spells it: `/` separators, no `./` or trailing
/// separator.
fn declared_relative(raw: &str) -> String {
    raw.trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_end_matches('/')
        .to_owned()
}

fn retained_copies(root: &Path) -> Vec<String> {
    let Some(parent) = root.parent() else {
        return Vec::new();
    };
    let Some(name) = root.file_name().and_then(|name| name.to_str()) else {
        return Vec::new();
    };
    let prefix = format!("{name}-g");
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut kept: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|entry| {
            entry
                .strip_prefix(&prefix)
                .is_some_and(|suffix| suffix.parse::<u64>().is_ok())
        })
        .collect();
    kept.sort();
    kept
}

fn discard(path: &Path) {
    let _ = fs::remove_dir_all(path);
}

fn nonce() -> String {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_ok() {
        return hex(&bytes);
    }
    format!(
        "{:x}{:x}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default()
    )
}

/// The real path, without the Windows verbatim prefix `fs::canonicalize`
/// adds. The prefix is an implementation detail of the call, not part of a
/// path a state entry records or a prefix check compares.
fn canonical(path: &Path) -> io::Result<PathBuf> {
    Ok(strip_verbatim(fs::canonicalize(path)?))
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.as_os_str().to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            if let Some(unc) = rest.strip_prefix(r"UNC\") {
                return PathBuf::from(format!(r"\\{unc}"));
            }
            if rest.as_bytes().get(1) == Some(&b':') {
                return PathBuf::from(rest);
            }
        }
    }
    path
}

/// A home that exists resolves once, so every recorded root is relative to the
/// same spelling a later request resolves. An unresolved or absent home stays
/// as given; the write path reports it and the read path answers empty.
fn resolved_home(home: &Path) -> PathBuf {
    if home.as_os_str().is_empty() {
        return home.to_path_buf();
    }
    canonical(home).unwrap_or_else(|_| home.to_path_buf())
}

#[cfg(test)]
#[path = "plugin_store_tests.rs"]
mod tests;
