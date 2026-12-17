//! The skill store's read side (Go `internal/ext/skill`): a skill file on disk
//! becomes one discovered record. A skill is a folder named after it holding
//! `SKILL.md`, or a flat `<name>.md`; roots are scanned in priority order and a
//! later root never overrides an earlier one.
//!
//! What the caller owns stays injected: the root list, the scan depth, the
//! disabled switch, and the activation answer all arrive as inputs, because the
//! config section and the activation record live in crates this one may not
//! reach. Composing those inputs, and everything that runs a skill, lives behind
//! this seam; removal is the one write the store owns, because it is the one
//! whose target only the store can name.

mod frontmatter;
pub mod install;
mod removal;
mod source;

pub use removal::{RemovalError, RemovalTarget, removable};
pub use source::{SkillSource, SkillSources};

use crate::adapters::{SkillEntry, SkillRecord};
use frontmatter::{Document, Value, raw_block, scan_lines, split_block, strict_bool};
use reasonix_contract::skill_name::{is_valid_skill_name, resolve_skill_name, skill_name_key};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use unicode_segmentation::UnicodeSegmentation;

/// The canonical filename inside a directory-layout skill (Go `SkillFile`).
pub const SKILL_FILE: &str = "SKILL.md";

/// The folder skills are discovered under and installed into, inside a scope's
/// root (Go `skill.SkillsDirname`).
pub const SKILLS_DIRNAME: &str = "skills";

/// Where a skill came from. Higher-priority scopes win a name collision, and the
/// spellings are the ones `adapters::SkillRecord` carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillScope {
    Project,
    Custom,
    Global,
    Builtin,
}

impl SkillScope {
    /// The stored spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            SkillScope::Project => "project",
            SkillScope::Custom => "custom",
            SkillScope::Global => "global",
            SkillScope::Builtin => "builtin",
        }
    }
}

/// One discovery directory, as its owner composed it. `flat_marker_required`
/// marks a root holding ordinary documents too, where a flat file must declare
/// skill frontmatter; `force_subagent` marks a root of imported agents.
#[derive(Debug, Clone)]
pub struct SkillRoot {
    pub dir: PathBuf,
    pub scope: SkillScope,
    /// Installed plugin packages owning this root; a skill fans out once per
    /// owner so each keeps its package-qualified name.
    pub plugins: Vec<String>,
    pub flat_marker_required: bool,
    pub force_subagent: bool,
}

/// A root directory's readability (Go `PathStatus`): a directory nobody created
/// yet is the common case and must not read as a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootStatus {
    Ok,
    Missing,
    NotDirectory,
    Unreadable,
}

/// One discovery directory with the status the scan found.
#[derive(Debug, Clone)]
pub struct RootInfo {
    pub dir: PathBuf,
    pub scope: SkillScope,
    /// Discovery order, lowest number first; an earlier root wins a name clash.
    pub priority: usize,
    pub status: RootStatus,
}

/// The caller's durable switch for one skill, read once per listing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Activation {
    pub enabled: bool,
    /// Where that decision lives — `project`, `global`, or empty when inherited.
    pub switch_scope: String,
}

/// Supplies the names switched off right now, so a store built before a flip
/// still answers for the session running now (Go `Options.DisabledNames`).
pub type DisabledNames = Arc<dyn Fn() -> Vec<String> + Send + Sync>;
/// Answers whether one skill may run and where that decision lives.
pub type Activations = Arc<dyn Fn(&str) -> Activation + Send + Sync>;

/// The switch that never moves, for a caller whose disabled set is a literal
/// rather than a decision someone can change (Go `StaticDisabled`).
pub fn static_disabled(names: &[&str]) -> DisabledNames {
    let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
    Arc::new(move || names.clone())
}

/// A shared switch a test or a host can move between two listings.
pub fn cell_disabled(cell: Arc<Mutex<Vec<String>>>) -> DisabledNames {
    Arc::new(move || cell.lock().map(|n| n.clone()).unwrap_or_default())
}

/// What a scan had to decide on the author's behalf. Each is a discovery
/// outcome, not a sentence a caller has to interpret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoverNote {
    /// A candidate file that would not open or decode (Go refuses it, :794).
    SkillFileUnreadable { path: PathBuf },
    /// A block YAML refused, so the store read its top-level lines instead.
    FrontmatterNotYaml { path: PathBuf },
    /// A root-level skill with no `description:`: it loads, and no index shows it.
    DescriptionMissing { name: String, path: PathBuf },
    /// A hide flag neither absent nor a boolean; the record holds the decision.
    InvocationFlagUnreadable {
        key: String,
        raw: String,
        path: PathBuf,
    },
}

/// One discovery pass: the records in root order and what the pass had to say.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScanOutcome {
    pub skills: Vec<SkillRecord>,
    pub notes: Vec<DiscoverNote>,
}

/// Builds a store. `max_depth` arrives from the caller that reads the config
/// section and is clamped here, so an unset or runaway value cannot widen the
/// scan past what the reference walks.
pub struct SkillStoreOptions {
    pub roots: Vec<SkillRoot>,
    pub max_depth: usize,
    pub disabled: DisabledNames,
    pub activations: Activations,
}

/// Go `SkillMaxDepth` / `normalizeMaxDepth` (`skills.max_depth`): zero means
/// nobody said, and a declared depth is clamped rather than rejected.
const DEFAULT_MAX_DEPTH: usize = 3;
const MAX_DEPTH_CEILING: usize = 5;

fn normalize_max_depth(depth: usize) -> usize {
    if depth == 0 {
        DEFAULT_MAX_DEPTH
    } else {
        depth.min(MAX_DEPTH_CEILING)
    }
}

/// Resolves skills across the injected roots. Every listing re-reads the roots
/// and the injected answers, so a switch flipped between two calls shows up in
/// the second one.
pub struct SkillStore {
    roots: Vec<SkillRoot>,
    max_depth: usize,
    disabled: DisabledNames,
    activations: Activations,
}

impl SkillStore {
    /// A store over the injected roots and suppliers.
    pub fn new(options: SkillStoreOptions) -> Self {
        Self {
            roots: options.roots,
            max_depth: normalize_max_depth(options.max_depth),
            disabled: options.disabled,
            activations: options.activations,
        }
    }

    /// The discovery directories and their readability.
    pub fn roots(&self) -> Vec<RootInfo> {
        self.roots
            .iter()
            .enumerate()
            .map(|(priority, r)| RootInfo {
                dir: r.dir.clone(),
                scope: r.scope,
                priority,
                status: path_status(&r.dir),
            })
            .collect()
    }

    /// One pass over every readable root, disabled names dropped, plugin owners
    /// fanned out, activation answered per record (Go `discover`).
    pub fn scan(&self) -> ScanOutcome {
        let disabled = self.disabled_set();
        let mut out = ScanOutcome::default();
        for root in &self.roots {
            // An unusable root is skipped, not narrated: `roots` carries its
            // status, and a scan note is for something inside a walked root.
            if path_status(&root.dir) != RootStatus::Ok {
                continue;
            }
            let mut found = Vec::new();
            let mut notes = Vec::new();
            self.walk(
                root,
                &root.dir,
                1,
                &mut HashSet::new(),
                &mut found,
                &mut notes,
            );
            out.notes.append(&mut notes);
            for mut sk in found {
                if disabled.contains(&skill_name_key(&sk.name)) {
                    continue;
                }
                if root.plugins.is_empty() {
                    out.skills.push(self.with_activation(&mut sk));
                    continue;
                }
                for plugin in &root.plugins {
                    let mut owned = sk.clone();
                    owned.plugin = plugin.clone();
                    if root.force_subagent {
                        owned.slash_prefix = format!("{plugin}:agent");
                    }
                    out.skills.push(self.with_activation(&mut owned));
                }
            }
        }
        out
    }

    /// Every discovered skill, deduped by its bare name with the earliest root
    /// winning and sorted for a stable index (Go `List`).
    pub fn list(&self) -> Vec<SkillRecord> {
        let mut by_name: HashMap<String, SkillRecord> = HashMap::new();
        for sk in self.scan().skills {
            by_name.entry(sk.name.clone()).or_insert(sk);
        }
        let mut out: Vec<SkillRecord> = by_name.into_values().collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// The management listing's rows: every discovered skill plus the two
    /// write-side facts a record cannot answer — what uninstalling would delete,
    /// and where an installed copy came from (Go `serve.skills`, :119-151).
    pub fn entries(&self, sources: &SkillSources) -> Vec<SkillEntry> {
        self.list()
            .iter()
            .map(|rec| self.entry(rec, sources))
            .collect()
    }

    /// One row, including the removal target the store itself names (Go
    /// `Controller.SkillRemoval`, control/skill.go:231-238).
    pub fn entry(&self, rec: &SkillRecord, sources: &SkillSources) -> SkillEntry {
        let mut row = SkillEntry::from_record(rec);
        if removable(rec) {
            match self.removal_target(rec) {
                RemovalTarget::Folder(dir) => {
                    row.removes = dir.to_string_lossy().into_owned();
                    row.removes_folder = true;
                }
                RemovalTarget::File(file) => row.removes = file.to_string_lossy().into_owned(),
            }
        }
        row.source = sources.of(rec);
        row
    }

    /// The user-facing slash directory: one row per slash name, a skill the
    /// author hid from typed invocation absent, ordered by slash name.
    pub fn slash_list(&self) -> Vec<SkillRecord> {
        self.visible_slash(self.scan().skills)
    }

    /// Resolves a visible qualified name or a compatible short name (Go
    /// `ResolveSlashSkill`). A short name is refused when several plugin
    /// packages contribute it.
    pub fn resolve_slash(&self, name: &str) -> Option<SkillRecord> {
        let skills = self.scan().skills;
        let sk = resolve_slash_name(&skills, name)?;
        (!sk.disable_user_invocation).then_some(sk)
    }

    /// One skill by its bare identifier, as discovered.
    pub fn read(&self, name: &str) -> Result<SkillRecord, SkillLookup> {
        if !is_valid_skill_name(name) {
            return Err(SkillLookup::InvalidName {
                name: name.to_owned(),
            });
        }
        let wanted = normalize_name(name);
        self.list()
            .into_iter()
            .find(|sk| sk.name == wanted)
            .ok_or_else(|| SkillLookup::NotFound {
                name: name.to_owned(),
            })
    }

    fn visible_slash(&self, skills: Vec<SkillRecord>) -> Vec<SkillRecord> {
        let mut by_name: HashMap<String, SkillRecord> = HashMap::new();
        for sk in skills {
            let name = slash_name(&sk);
            if name.is_empty() {
                continue;
            }
            by_name.entry(name).or_insert(sk);
        }
        let mut out: Vec<SkillRecord> = by_name
            .into_values()
            .filter(|sk| !sk.disable_user_invocation)
            .collect();
        out.sort_by(|a, b| {
            let (x, y) = (slash_name(a), slash_name(b));
            x.cmp(&y)
        });
        out
    }

    fn disabled_set(&self) -> HashSet<String> {
        ((self.disabled)())
            .iter()
            .filter_map(|name| {
                let key = skill_name_key(name);
                (!key.is_empty()).then_some(key)
            })
            .collect()
    }

    fn with_activation(&self, sk: &mut SkillRecord) -> SkillRecord {
        let answer = (self.activations)(&sk.name);
        sk.enabled = answer.enabled;
        sk.switch_scope = answer.switch_scope;
        sk.clone()
    }

    /// Walks one directory. Entries are read in name order, because a listing is
    /// compared byte for byte and the OS gives no order (Go's `os.ReadDir` sorts).
    fn walk(
        &self,
        root: &SkillRoot,
        dir: &Path,
        depth: usize,
        seen: &mut HashSet<PathBuf>,
        out: &mut Vec<SkillRecord>,
        notes: &mut Vec<DiscoverNote>,
    ) {
        if !seen.insert(scan_key(dir)) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        paths.sort();
        for path in paths {
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            let (is_dir, is_file) = entry_kinds(&path);
            if let Some(mut sk) = self.read_entry(root, &path, &name, is_dir, is_file, notes) {
                let described = !sk.description.trim().is_empty();
                if depth == 1 && !described {
                    notes.push(DiscoverNote::DescriptionMissing {
                        name: sk.name.clone(),
                        path: path.clone(),
                    });
                }
                // A deeper skill with no description is a file the author left
                // inside another skill's tree, not a playbook (Go :713).
                if depth == 1 || described {
                    if root.force_subagent {
                        apply_force_subagent(&mut sk);
                    }
                    out.push(sk);
                }
                continue;
            }
            if depth >= self.max_depth || !is_dir || is_skipped_dir(&name) {
                continue;
            }
            self.walk(root, &path, depth + 1, seen, out, notes);
        }
    }

    /// Turns one entry into a record. A directory is a skill when it holds
    /// `SKILL.md`; a flat `.md` is one when its stem is a name and, in a root
    /// that also holds prose, when it declares skill frontmatter.
    fn read_entry(
        &self,
        root: &SkillRoot,
        path: &Path,
        name: &str,
        is_dir: bool,
        is_file: bool,
        notes: &mut Vec<DiscoverNote>,
    ) -> Option<SkillRecord> {
        if is_dir {
            if !is_valid_skill_name(name) {
                return None;
            }
            let file = path.join(SKILL_FILE);
            if std::fs::metadata(&file).is_err() {
                return None;
            }
            return parse_skill(&file, name, root.scope, false, notes);
        }
        if !is_file || !name.to_lowercase().ends_with(".md") {
            return None;
        }
        let stem = name[..name.len() - 3].to_owned();
        if !is_valid_skill_name(&stem) {
            return None;
        }
        parse_skill(path, &stem, root.scope, root.flat_marker_required, notes)
    }
}

/// Why a name resolves to nothing the store can hand back.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SkillLookup {
    /// The request is not an identifier a skill could ever hold.
    #[error("skill name {name:?} is not a usable identifier")]
    InvalidName { name: String },
    /// Nothing discovered answers to it (Go `NotFoundError`).
    #[error("unknown skill: {name}")]
    NotFound { name: String },
}

/// The user-facing slash identifier: a plugin skill is package-qualified, a
/// project skill plain (Go `Skill.SlashName`).
fn slash_name(rec: &SkillRecord) -> String {
    let prefix = rec.slash_prefix.trim();
    let prefix = if prefix.is_empty() {
        rec.plugin.trim()
    } else {
        prefix
    };
    if prefix.is_empty() {
        rec.name.clone()
    } else {
        format!("{prefix}:{}", rec.name)
    }
}

/// A visible qualified name, then a short name nobody has to qualify.
fn resolve_slash_name(skills: &[SkillRecord], name: &str) -> Option<SkillRecord> {
    let trimmed = name.trim();
    let wanted = normalize_name(trimmed.strip_prefix('/').unwrap_or(trimmed));
    if wanted.is_empty() {
        return None;
    }
    if let Some(hit) = skills.iter().find(|sk| slash_name(sk) == wanted) {
        return Some((*hit).clone());
    }
    if wanted.contains(':') || !is_valid_skill_name(&wanted) {
        return None;
    }
    let winners: Vec<&SkillRecord> = skills.iter().filter(|sk| sk.name == wanted).collect();
    let first = *winners.first()?;
    let packages: HashSet<&str> = winners
        .iter()
        .map(|sk| sk.plugin.as_str())
        .filter(|p| !p.is_empty())
        .collect();
    if !first.plugin.is_empty() && packages.len() > 1 {
        return None;
    }
    Some(first.clone())
}

fn normalize_name(name: &str) -> String {
    if unicode_normalization::is_nfc(name) {
        name.to_owned()
    } else {
        use unicode_normalization::UnicodeNormalization;
        name.nfc().collect()
    }
}

/// Classifies a root without failing on the common case of "not created yet"
/// (Go `pathStatus`).
fn path_status(dir: &Path) -> RootStatus {
    match std::fs::metadata(dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => RootStatus::Missing,
        // A path whose parent is a file is not "not created yet": Go reads it as
        // unreadable, and a root that cannot be classified is never skipped.
        Err(_) => RootStatus::Unreadable,
        Ok(info) if !info.is_dir() => RootStatus::NotDirectory,
        Ok(_) => match std::fs::read_dir(dir) {
            Ok(_) => RootStatus::Ok,
            Err(_) => RootStatus::Unreadable,
        },
    }
}

/// Resolves a directory to itself, so a link and its target scan once.
fn scan_key(dir: &Path) -> PathBuf {
    std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
}

/// Directories a skill never lives in, including the two whose content belongs
/// to the skill beside them (Go `shouldSkipScanDir`).
fn is_skipped_dir(name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    matches!(
        name.to_lowercase().as_str(),
        "assets" | "node_modules" | "references" | "scripts"
    )
}

/// An entry's own kinds, following a link to its target so a linked skill
/// directory is discovered like a real one and a broken link is not.
fn entry_kinds(path: &Path) -> (bool, bool) {
    let own = std::fs::symlink_metadata(path).map(|m| m.file_type());
    match own {
        Ok(t) if t.is_dir() => (true, false),
        Ok(t) if t.is_file() => (false, true),
        _ => match std::fs::metadata(path) {
            Ok(m) => (m.is_dir(), m.is_file()),
            Err(_) => (false, false),
        },
    }
}

/// The frontmatter keys that say "this file is a skill" in a root that also
/// holds ordinary documentation (Go `skillMarkerFrontmatterKeys`).
const MARKER_KEYS: [&str; 21] = [
    "description",
    "name",
    "runas",
    "context",
    "agent",
    "allowed-tools",
    "model",
    "effort",
    "read-only",
    "triggers",
    "negative-triggers",
    "auto-use",
    "cost",
    "color",
    "invocation",
    "requires",
    "profiles",
    "disable-model-invocation",
    "user-invocable",
    "argument-hint",
    "paths",
];

/// Bounds on the descriptive fields: a skill can come from a cloned repository
/// and these reach the interface (Go `spec_fields.go`).
const SPEC_LICENSE_MAX: usize = 256;
const SPEC_COMPATIBILITY_MAX: usize = 500;
const SPEC_METADATA_MAX: usize = 32;
const SPEC_META_KEY_MAX: usize = 64;
const SPEC_META_VALUE_MAX: usize = 256;

/// Reads and decodes one skill file, then maps the frontmatter onto a record. A
/// file that will not open or decode is not a skill, and the pass says which
/// (Go `parseSkill`, :793).
fn parse_skill(
    path: &Path,
    stem: &str,
    scope: SkillScope,
    require_skill_marker: bool,
    notes: &mut Vec<DiscoverNote>,
) -> Option<SkillRecord> {
    let Ok(bytes) = reasonix_core::fileencoding::read_file_utf8(path) else {
        notes.push(DiscoverNote::SkillFileUnreadable {
            path: path.to_path_buf(),
        });
        return None;
    };
    let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
    let content = strip_bom(&text);
    let (doc, body) = split_block(content);
    let mut flat = doc.legacy_flat();
    let mut unreadable = false;
    if let Some(raw) = flat.is_empty().then(|| raw_block(content)).flatten() {
        flat = scan_lines(raw);
        unreadable = true;
    }
    if require_skill_marker && !has_skill_marker(content, &flat) {
        return None;
    }
    if unreadable {
        notes.push(DiscoverNote::FrontmatterNotYaml {
            path: path.to_path_buf(),
        });
    }
    let declared = flat.get("name").map(String::as_str).unwrap_or_default();
    let flags = parse_invocation_flags(&flat);
    for (key, raw) in flags.unreadable {
        notes.push(DiscoverNote::InvocationFlagUnreadable {
            key,
            raw,
            path: path.to_path_buf(),
        });
    }
    let rec = SkillRecord {
        name: resolve_skill_name(stem, declared),
        plugin: String::new(),
        slash_prefix: String::new(),
        scope: scope.as_str().to_owned(),
        path: path.to_string_lossy().into_owned(),
        description: value(&flat, "description"),
        body: body.trim().to_owned(),
        subagent: parse_run_as(&flat),
        model: value(&flat, "model"),
        effort: value(&flat, "effort"),
        allowed_tools: parse_allowed_tools(&flat),
        read_only: parse_bool(&value(&flat, "read-only")),
        invocation: parse_invocation(&value(&flat, "invocation")),
        disable_model_invocation: flags.disable_model,
        disable_user_invocation: flags.disable_user,
        license: doc
            .scalar("license")
            .map(|s| clip(s.trim(), SPEC_LICENSE_MAX))
            .unwrap_or_default(),
        compatibility: doc
            .scalar("compatibility")
            .map(|s| clip(s.trim(), SPEC_COMPATIBILITY_MAX))
            .unwrap_or_default(),
        metadata: spec_metadata(&doc),
        // The caller answers these; a store that guessed would outlive the answer.
        enabled: false,
        switch_scope: String::new(),
    };
    Some(rec)
}

fn value(flat: &HashMap<String, String>, key: &str) -> String {
    flat.get(key)
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
}

fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{FEFF}').unwrap_or(text)
}

fn spec_metadata(doc: &Document) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(fields) = doc.mapping("metadata") else {
        return out;
    };
    for f in fields {
        let Value::Scalar(text) = &f.value else {
            continue;
        };
        let key = f.key.trim();
        if key.is_empty() || out.len() >= SPEC_METADATA_MAX {
            continue;
        }
        out.insert(
            clip(key, SPEC_META_KEY_MAX),
            clip(text.trim(), SPEC_META_VALUE_MAX),
        );
    }
    out
}

/// Go `textutil.ClipGraphemes`: the bound counts grapheme clusters, the ellipsis
/// lives inside it, and a budget of one keeps its cluster instead of appending.
fn clip(text: &str, max: usize) -> String {
    let budget = max.max(1);
    let clusters: Vec<&str> = text.graphemes(true).collect();
    if clusters.len() <= budget {
        return text.to_owned();
    }
    let keep = budget - 1;
    if keep == 0 {
        return clusters[0].to_owned();
    }
    let mut out: String = clusters[..keep].concat();
    out.push('…');
    out
}

/// Whether the file declares itself a skill, in the flat view or in the block's
/// own lines (Go `hasSkillMarker`).
fn has_skill_marker(content: &str, flat: &HashMap<String, String>) -> bool {
    if MARKER_KEYS.iter().any(|k| !value(flat, k).is_empty()) {
        return true;
    }
    let Some(raw) = raw_block(content) else {
        return false;
    };
    raw.split('\n').any(|line| {
        line.split_once(':')
            .map(|(k, _)| MARKER_KEYS.contains(&normalize_key(k).as_str()))
            .unwrap_or(false)
    })
}

fn normalize_key(key: &str) -> String {
    key.trim().to_lowercase()
}

/// `runas: subagent`, `context: fork`, or a non-empty `agent:` all fork the turn;
/// anything else runs inline (Go `parseRunAs`).
fn parse_run_as(flat: &HashMap<String, String>) -> bool {
    value(flat, "runas") == "subagent"
        || value(flat, "context").eq_ignore_ascii_case("fork")
        || !value(flat, "agent").is_empty()
}

/// Anything other than `manual` is `auto`, which is the existing universal
/// behavior (Go `parseInvocation`).
fn parse_invocation(raw: &str) -> String {
    if raw.trim().eq_ignore_ascii_case("manual") {
        "manual".to_owned()
    } else {
        "auto".to_owned()
    }
}

fn parse_bool(raw: &str) -> bool {
    matches!(
        raw.trim().to_lowercase().as_str(),
        "true" | "yes" | "1" | "on"
    )
}

/// The two hide flags, plus every declaration the parser had to decide on the
/// author's behalf so the pass can say which it was (Go `InvocationFlags.Invalid`).
struct InvocationFlags {
    disable_model: bool,
    disable_user: bool,
    /// `(key, as written)` for a value neither absent nor a boolean.
    unreadable: Vec<(String, String)>,
}

/// An unreadable `disable-model-invocation` restricts the skill, an unreadable
/// `user-invocable` leaves its slash name alone: hiding a skill nobody asked to
/// hide is the worse failure (Go `parseInvocationFlags`, :29).
fn parse_invocation_flags(flat: &HashMap<String, String>) -> InvocationFlags {
    let model = value(flat, "disable-model-invocation");
    let user = value(flat, "user-invocable");
    let (model_read, user_read) = (strict_bool(&model), strict_bool(&user));
    let disable_model = !model.is_empty() && model_read.unwrap_or(true);
    let disable_user = !user.is_empty() && user_read.is_some_and(|v| !v);
    let mut unreadable = Vec::new();
    if model_read.is_none() && !model.is_empty() {
        unreadable.push(("disable-model-invocation".to_owned(), model));
    }
    if user_read.is_none() && !user.is_empty() {
        unreadable.push(("user-invocable".to_owned(), user));
    }
    InvocationFlags {
        disable_model,
        disable_user,
        unreadable,
    }
}

/// `allowed-tools`, else `tools`: commas or whitespace separate rules, and a
/// separator inside parentheses stays inside its rule (Go `parseAllowedTools`).
fn parse_allowed_tools(flat: &HashMap<String, String>) -> Vec<String> {
    let declared = value(flat, "allowed-tools");
    let fallback = value(flat, "tools");
    let raw = match declared.is_empty() {
        true => fallback,
        false => declared,
    };
    let raw = unwrap_bracket_list(&raw);
    let rules = split_rule_list(raw).unwrap_or_else(|| split_csv(raw));
    rules
        .into_iter()
        .map(|r| r.trim_matches(|c| c == '"' || c == '\'').to_owned())
        .filter(|r| !r.is_empty())
        .collect()
}

fn unwrap_bracket_list(raw: &str) -> &str {
    if raw.len() >= 2 && raw.starts_with('[') && raw.ends_with(']') {
        raw[1..raw.len() - 1].trim()
    } else {
        raw
    }
}

/// `None` marks unbalanced parentheses, where the caller falls back to a plain
/// comma split rather than dropping the declaration (Go `rulelist.Split`).
fn split_rule_list(raw: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut depth = 0usize;
    for (i, ch) in raw.char_indices() {
        match ch {
            '(' => {
                if start.is_none() {
                    start = Some(i);
                }
                depth += 1;
            }
            ')' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            _ if depth == 0 && (ch == ',' || ch.is_whitespace()) => {
                let Some(from) = start.take() else { continue };
                let rule = raw[from..i].trim();
                if !rule.is_empty() {
                    out.push(rule.to_owned());
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(i);
                }
            }
        }
    }
    if depth != 0 {
        return None;
    }
    if let Some(from) = start {
        let rule = raw[from..].trim();
        if !rule.is_empty() {
            out.push(rule.to_owned());
        }
    }
    Some(out)
}

fn split_csv(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty())
        .collect()
}

/// Imported agents run isolated and are invoked by hand, and their short tool
/// names are the kernel's (Go `discoverRoot`'s force-subagent pass).
fn apply_force_subagent(sk: &mut SkillRecord) {
    sk.subagent = true;
    sk.invocation = "manual".to_owned();
    sk.allowed_tools = map_agent_tools(&sk.allowed_tools);
    if is_agent_model_alias(&sk.model) {
        sk.model.clear();
    }
}

fn is_agent_model_alias(model: &str) -> bool {
    matches!(
        model.trim().to_lowercase().as_str(),
        "sonnet" | "opus" | "haiku" | "inherit"
    )
}

fn map_agent_tools(tools: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in tools {
        let mapped = match name.trim().to_lowercase().as_str() {
            "read" => "read_file",
            "write" => "write_file",
            "edit" => "edit_file",
            "bash" => "bash",
            "grep" => "grep",
            "glob" => "glob",
            "ls" => "ls",
            "webfetch" => "web_fetch",
            "websearch" => "web_search",
            _ => name.trim(),
        };
        if !mapped.is_empty() && !out.iter().any(|seen| seen == mapped) {
            out.push(mapped.to_owned());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(dir: &Path) -> SkillRoot {
        SkillRoot {
            dir: dir.to_path_buf(),
            scope: SkillScope::Project,
            plugins: Vec::new(),
            flat_marker_required: false,
            force_subagent: false,
        }
    }

    /// Go's controller answer when no activation row exists: what is declared is
    /// on. Test-only, because a production caller has a real switch to inject.
    fn always_enabled() -> Activations {
        Arc::new(|_| Activation {
            enabled: true,
            switch_scope: String::new(),
        })
    }

    fn store(dir: &Path) -> SkillStore {
        SkillStore::new(SkillStoreOptions {
            roots: vec![root(dir)],
            max_depth: MAX_DEPTH_CEILING,
            disabled: static_disabled(&[]),
            activations: always_enabled(),
        })
    }

    fn write(dir: &Path, rel: &str, body: &str) -> PathBuf {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).unwrap();
        std::fs::write(&path, body).unwrap();
        path
    }

    const PDF: &str = "---\nname: pdf\ndescription: Reads a PDF\n---\nBody\n";

    #[test]
    fn a_folder_is_named_by_the_folder_and_holds_its_file() {
        let tmp = tempfile::tempdir().expect("root");
        write(tmp.path(), "pdf/SKILL.md", PDF);
        let listed = store(tmp.path()).list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "pdf");
        assert_eq!(listed[0].description, "Reads a PDF");
        assert_eq!(listed[0].body, "Body");
        assert_eq!(listed[0].scope, "project");
        assert_eq!(Path::new(&listed[0].path).file_name().unwrap(), SKILL_FILE);
    }

    #[test]
    fn a_nested_skill_is_one_only_when_it_describes_itself() {
        let tmp = tempfile::tempdir().expect("root");
        write(tmp.path(), "notes.md", "# prose only\n");
        write(tmp.path(), "a/deep/audit/SKILL.md", PDF);
        write(
            tmp.path(),
            "a/deep/declined/SKILL.md",
            "---\nname: declined\ndescription: null\n---\n",
        );
        write(
            tmp.path(),
            "a/deep/hollow/SKILL.md",
            "---\nname: hollow\n---\n",
        );
        let outcome = store(tmp.path()).scan();
        let names: Vec<String> = outcome.skills.iter().map(|s| s.name.clone()).collect();
        // A description written as `null` is still a description the author
        // wrote, so the folder is a skill (Go reads the node's text).
        assert_eq!(names, ["pdf", "declined", "notes"]);
        assert_eq!(
            outcome
                .skills
                .iter()
                .find(|s| s.name == "declined")
                .unwrap()
                .description,
            "null"
        );
        assert_eq!(
            outcome.notes,
            vec![DiscoverNote::DescriptionMissing {
                name: "notes".into(),
                path: tmp.path().join("notes.md"),
            }]
        );
    }

    #[test]
    fn a_root_that_holds_prose_needs_a_declared_key() {
        let tmp = tempfile::tempdir().expect("root");
        write(tmp.path(), "plain.md", "# just notes\n");
        write(
            tmp.path(),
            "flat.md",
            "---\ndescription: A skill\n---\nBody\n",
        );
        let r = SkillRoot {
            flat_marker_required: true,
            ..root(tmp.path())
        };
        let listed = SkillStore::new(SkillStoreOptions {
            roots: vec![r],
            max_depth: MAX_DEPTH_CEILING,
            disabled: static_disabled(&[]),
            activations: always_enabled(),
        })
        .list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "flat");
    }

    /// A marker the author indented is still a marker: the line scan says whether
    /// a file declares itself a skill, and it never second-guesses the indent.
    #[test]
    fn a_marker_indented_in_a_block_yaml_refused_is_still_a_marker() {
        let tmp = tempfile::tempdir().expect("root");
        write(
            tmp.path(),
            "nested.md",
            "---\n[unbalanced\n  description: d\n---\nBody\n",
        );
        let r = SkillRoot {
            flat_marker_required: true,
            ..root(tmp.path())
        };
        let listed = SkillStore::new(SkillStoreOptions {
            roots: vec![r],
            max_depth: MAX_DEPTH_CEILING,
            disabled: static_disabled(&[]),
            activations: always_enabled(),
        })
        .list();
        assert_eq!(
            listed.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["nested"]
        );
    }

    #[test]
    fn an_unset_depth_walks_three_and_a_wider_one_walks_the_ceiling() {
        let tmp = tempfile::tempdir().expect("root");
        // One skill per chain, at three, four and five folders deep: a folder that
        // is itself a skill is never descended, so each depth needs its own path.
        for (rel, depth) in [("a/b/c", "3"), ("d/e/f/g", "4"), ("h/i/j/k/l", "5")] {
            write(
                tmp.path(),
                &format!("{rel}/SKILL.md"),
                &format!("---\ndescription: at {depth}\n---\n"),
            );
        }
        let names = |max_depth: usize| -> Vec<String> {
            SkillStore::new(SkillStoreOptions {
                roots: vec![root(tmp.path())],
                max_depth,
                disabled: static_disabled(&[]),
                activations: always_enabled(),
            })
            .list()
            .into_iter()
            .map(|s| s.name)
            .collect()
        };
        assert_eq!(names(0), ["c"]);
        assert_eq!(names(4), ["c", "g"]);
        assert_eq!(names(99), ["c", "g", "l"]);
    }

    #[test]
    fn a_missing_root_and_a_root_that_is_a_file_are_said_not_hidden() {
        let tmp = tempfile::tempdir().expect("root");
        let missing = tmp.path().join("never-created");
        let st = store(&missing);
        let outcome = st.scan();
        assert!(outcome.skills.is_empty());
        // The root's own status is the saying; a scan note is for what is inside
        // a root that was walked.
        assert!(outcome.notes.is_empty());
        assert_eq!(st.roots()[0].status, RootStatus::Missing);

        let as_file = tmp.path().join("afile");
        std::fs::write(&as_file, "x").unwrap();
        let st = store(&as_file);
        assert_eq!(st.roots()[0].status, RootStatus::NotDirectory);
        assert!(st.scan().notes.is_empty());
    }

    #[test]
    fn a_candidate_that_is_not_a_readable_file_is_reported() {
        let tmp = tempfile::tempdir().expect("root");
        // `SKILL.md` as a directory is the unreadable case a host can build on
        // every platform; Go drops the file at :794, this says so out loud.
        std::fs::create_dir_all(tmp.path().join("broken").join(SKILL_FILE)).unwrap();
        let outcome = store(tmp.path()).scan();
        assert!(outcome.skills.is_empty());
        assert_eq!(
            outcome.notes,
            vec![DiscoverNote::SkillFileUnreadable {
                path: tmp.path().join("broken").join(SKILL_FILE),
            }]
        );
    }

    #[test]
    fn a_block_that_is_not_yaml_is_read_line_by_line_and_said_so() {
        let tmp = tempfile::tempdir().expect("root");
        write(
            tmp.path(),
            "odd/SKILL.md",
            "---\nname: odd\ndescription: x\n[unbalanced\nuser-invocable: false\n---\nBody\n",
        );
        let outcome = store(tmp.path()).scan();
        assert!(matches!(
            outcome.notes.as_slice(),
            [DiscoverNote::FrontmatterNotYaml { .. }]
        ));
        assert_eq!(outcome.skills.len(), 1);
        assert_eq!(outcome.skills[0].name, "odd");
        assert!(outcome.skills[0].disable_user_invocation);
        assert_eq!(outcome.skills[0].offered_slash_name(), "");
    }

    #[test]
    fn the_declared_aliases_all_mean_the_same_run_shape() {
        let tmp = tempfile::tempdir().expect("root");
        write(
            tmp.path(),
            "a/SKILL.md",
            "---\ndescription: d\nrunas: subagent\n---\n",
        );
        write(
            tmp.path(),
            "b/SKILL.md",
            "---\ndescription: d\ncontext: FORK\n---\n",
        );
        write(
            tmp.path(),
            "c/SKILL.md",
            "---\ndescription: d\nagent: reviewer\n---\n",
        );
        write(
            tmp.path(),
            "d/SKILL.md",
            "---\ndescription: d\nread-only: yes\nallowed-tools: read_file, grep(a, b)\nmodel: sonnet\n---\n",
        );
        write(
            tmp.path(),
            "e/SKILL.md",
            "---\ndescription: d\ntools: bash\n---\n",
        );
        write(
            tmp.path(),
            "f/SKILL.md",
            "---\ndescription: d\nmodel: sonnet\nallowed-tools: read, webfetch\n---\n",
        );
        let listed = store(tmp.path()).list();
        assert!(listed.iter().take(3).all(|sk| sk.subagent));
        assert!(!listed[4].subagent);
        assert!(listed[3].read_only);
        assert_eq!(listed[3].allowed_tools, ["read_file", "grep(a, b)"]);
        assert_eq!(listed[4].allowed_tools, ["bash"]);
        assert_eq!(listed[0].invocation, "auto");
        assert_eq!(listed[3].model, "sonnet");
        assert_eq!(listed[5].model, "sonnet");
        assert_eq!(listed[5].allowed_tools, ["read", "webfetch"]);

        // An imported-agent root forces the run shape onto every skill in it.
        let agents = SkillStore::new(SkillStoreOptions {
            roots: vec![SkillRoot {
                plugins: vec!["acme".to_owned()],
                force_subagent: true,
                flat_marker_required: true,
                ..root(tmp.path())
            }],
            max_depth: MAX_DEPTH_CEILING,
            disabled: static_disabled(&[]),
            activations: always_enabled(),
        });
        let forced = agents
            .resolve_slash("acme:agent:f")
            .expect("qualified agent name");
        assert!(forced.subagent);
        assert_eq!(forced.invocation, "manual");
        assert_eq!(forced.allowed_tools, ["read_file", "web_fetch"]);
        assert!(forced.model.is_empty());
    }

    #[test]
    fn either_declaration_hides_a_skill_from_a_surface() {
        let tmp = tempfile::tempdir().expect("root");
        write(
            tmp.path(),
            "hidden/SKILL.md",
            "---\ndescription: d\nuser-invocable: false\n---\n",
        );
        write(
            tmp.path(),
            "manual/SKILL.md",
            "---\ndescription: d\ninvocation:  MANUAL \n---\n",
        );
        write(
            tmp.path(),
            "reserved/SKILL.md",
            "---\ndescription: d\ndisable-model-invocation: true\n---\n",
        );
        write(
            tmp.path(),
            "broken/SKILL.md",
            "---\ndescription: d\ndisable-model-invocation: maybe\n---\n",
        );
        let listed = store(tmp.path()).list();
        let by = |n: &str| listed.iter().find(|sk| sk.name == n).unwrap().clone();
        assert!(by("hidden").disable_user_invocation);
        assert_eq!(by("hidden").offered_slash_name(), "");
        assert!(by("manual").is_manual());
        assert!(by("reserved").is_manual());
        assert!(!by("reserved").disable_user_invocation);
        // An unreadable restriction still restricts: fail closed, never free.
        assert!(by("broken").disable_model_invocation);
        let slash = store(tmp.path()).slash_list();
        assert!(!slash.iter().any(|sk| sk.name == "hidden"));
        assert!(slash.iter().any(|sk| sk.name == "manual"));
    }

    #[test]
    fn a_hide_flag_that_is_not_a_boolean_says_what_it_was_given() {
        let tmp = tempfile::tempdir().expect("root");
        write(
            tmp.path(),
            "model/SKILL.md",
            "---\ndescription: d\ndisable-model-invocation: perhaps\n---\n",
        );
        write(
            tmp.path(),
            "user/SKILL.md",
            "---\ndescription: d\nuser-invocable: sure\n---\n",
        );
        let pass = store(tmp.path()).scan();
        let given: Vec<(&str, &str)> = pass
            .notes
            .iter()
            .map(|note| match note {
                DiscoverNote::InvocationFlagUnreadable { key, raw, .. } => {
                    (key.as_str(), raw.as_str())
                }
                other => panic!("an unrelated note: {other:?}"),
            })
            .collect();
        assert_eq!(
            given,
            [
                ("disable-model-invocation", "perhaps"),
                ("user-invocable", "sure")
            ]
        );
        let record = |n: &str| pass.skills.iter().find(|sk| sk.name == n).unwrap().clone();
        assert!(record("model").disable_model_invocation);
        assert!(!record("user").disable_model_invocation);
        assert!(!record("user").disable_user_invocation);
        assert_eq!(record("user").offered_slash_name(), "user");
    }

    /// The YAML null and the absent key are different declarations, and only the
    /// written text tells them apart: `null` restricts the model arm, a bare
    /// `key:` is nothing the author said.
    #[test]
    fn an_explicit_null_flag_is_a_declaration_and_a_bare_key_is_not() {
        let tmp = tempfile::tempdir().expect("root");
        write(
            tmp.path(),
            "nullish/SKILL.md",
            "---\ndescription: d\ndisable-model-invocation: null\n---\n",
        );
        write(
            tmp.path(),
            "tilde/SKILL.md",
            "---\ndescription: d\nuser-invocable: ~\n---\n",
        );
        write(
            tmp.path(),
            "bare/SKILL.md",
            "---\ndescription: d\ndisable-model-invocation:\nuser-invocable:\n---\n",
        );
        let pass = store(tmp.path()).scan();
        let record = |n: &str| pass.skills.iter().find(|sk| sk.name == n).unwrap().clone();
        assert!(record("nullish").disable_model_invocation);
        assert_eq!(record("nullish").offered_slash_name(), "nullish");
        assert!(!record("tilde").disable_user_invocation);
        assert_eq!(record("tilde").offered_slash_name(), "tilde");
        assert!(!record("bare").disable_model_invocation);
        assert!(!record("bare").disable_user_invocation);
        let given: Vec<(&str, &str)> = pass
            .notes
            .iter()
            .map(|note| match note {
                DiscoverNote::InvocationFlagUnreadable { key, raw, .. } => {
                    (key.as_str(), raw.as_str())
                }
                other => panic!("an unrelated note: {other:?}"),
            })
            .collect();
        assert_eq!(
            given,
            [
                ("disable-model-invocation", "null"),
                ("user-invocable", "~")
            ]
        );
    }

    #[test]
    fn the_injected_answers_decide_the_record_and_are_re_read() {
        let tmp = tempfile::tempdir().expect("root");
        write(tmp.path(), "pdf/SKILL.md", PDF);
        write(tmp.path(), "off/SKILL.md", "---\ndescription: d\n---\n");
        let disabled = Arc::new(Mutex::new(vec!["pdf".to_string()]));
        let flips = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let activations = {
            let flips = Arc::clone(&flips);
            Arc::new(move |name: &str| {
                let flipped = flips.load(std::sync::atomic::Ordering::SeqCst);
                Activation {
                    enabled: !flipped || name != "off",
                    switch_scope: if flipped && name == "off" {
                        "project".to_owned()
                    } else {
                        String::new()
                    },
                }
            }) as Activations
        };
        let st = SkillStore::new(SkillStoreOptions {
            roots: vec![root(tmp.path())],
            max_depth: MAX_DEPTH_CEILING,
            disabled: cell_disabled(Arc::clone(&disabled)),
            activations,
        });
        let first = st.list();
        assert_eq!(
            first.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["off"]
        );
        assert!(first[0].enabled && first[0].switch_scope.is_empty());

        *disabled.lock().unwrap() = Vec::new();
        assert!(st.resolve_slash("pdf").is_some());
        flips.store(true, std::sync::atomic::Ordering::SeqCst);
        let after = st.list();
        assert_eq!(after.len(), 2);
        let off = after.iter().find(|s| s.name == "off").unwrap();
        assert!(!off.enabled);
        assert_eq!(off.switch_scope, "project");
        assert!(after.iter().find(|s| s.name == "pdf").unwrap().enabled);
    }

    #[test]
    fn one_tree_scanned_twice_agrees_with_itself() {
        let tmp = tempfile::tempdir().expect("root");
        write(
            tmp.path(),
            "zeta/SKILL.md",
            "---\ndescription: d\nmetadata:\n  b: two\n  a: one\n---\n",
        );
        write(
            tmp.path(),
            "alpha/SKILL.md",
            "---\ndescription: d\nname: beta\n---\n",
        );
        let st = store(tmp.path());
        let first = st.scan();
        assert_eq!(first, st.scan());
        let fresh = store(tmp.path());
        assert_eq!(first, fresh.scan());
        assert_eq!(
            serde_json::to_vec(&first.skills).unwrap(),
            serde_json::to_vec(&fresh.scan().skills).unwrap()
        );
        let order: Vec<&str> = first.skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(order, ["beta", "zeta"]);
        let zeta = first
            .skills
            .iter()
            .find(|s| s.name == "zeta")
            .expect("zeta");
        let keys: Vec<&str> = zeta.metadata.keys().map(String::as_str).collect();
        assert_eq!(keys, ["a", "b"]);
    }

    #[test]
    fn a_plugin_root_qualifies_and_a_project_root_does_not() {
        let tmp = tempfile::tempdir().expect("root");
        write(tmp.path(), "pdf/SKILL.md", PDF);
        let plugin = SkillRoot {
            plugins: vec!["acme".to_owned()],
            ..root(tmp.path())
        };
        let st = SkillStore::new(SkillStoreOptions {
            roots: vec![root(tmp.path()), plugin],
            max_depth: MAX_DEPTH_CEILING,
            disabled: static_disabled(&[]),
            activations: always_enabled(),
        });
        let names: Vec<String> = st.slash_list().iter().map(slash_name).collect();
        assert_eq!(names, ["acme:pdf", "pdf"]);
        assert_eq!(st.resolve_slash("pdf").unwrap().scope, "project");
        assert!(st.resolve_slash("acme:pdf").is_some());

        let agents = SkillStore::new(SkillStoreOptions {
            roots: vec![SkillRoot {
                plugins: vec!["acme".to_owned()],
                force_subagent: true,
                flat_marker_required: true,
                ..root(tmp.path())
            }],
            max_depth: MAX_DEPTH_CEILING,
            disabled: static_disabled(&[]),
            activations: always_enabled(),
        });
        let found = agents.resolve_slash("acme:agent:pdf").expect("qualified");
        assert!(found.subagent);
        assert_eq!(found.invocation, "manual");
        assert!(found.model.is_empty());
        // A short name several packages contribute is refused, not guessed.
        let two = SkillStore::new(SkillStoreOptions {
            roots: vec![
                SkillRoot {
                    plugins: vec!["acme".to_owned()],
                    ..root(tmp.path())
                },
                SkillRoot {
                    plugins: vec!["other".to_owned()],
                    ..root(tmp.path())
                },
            ],
            max_depth: MAX_DEPTH_CEILING,
            disabled: static_disabled(&[]),
            activations: always_enabled(),
        });
        assert!(two.resolve_slash("pdf").is_none());
        assert!(two.resolve_slash("acme:pdf").is_some());
    }

    #[test]
    fn a_directory_that_is_not_a_name_is_not_a_skill() {
        let tmp = tempfile::tempdir().expect("root");
        write(tmp.path(), "not a name/readme.txt", "prose\n");
        write(
            tmp.path(),
            "not a name/inner/SKILL.md",
            "---\ndescription: nested in a folder that is not a name\n---\n",
        );
        write(tmp.path(), ".hidden/SKILL.md", "---\ndescription: d\n---\n");
        write(
            tmp.path(),
            "shared/references/deep/SKILL.md",
            "---\ndescription: d\n---\n",
        );
        write(tmp.path(), "pdf/SKILL.md", PDF);
        write(
            tmp.path(),
            "pdf/references/deep/SKILL.md",
            "---\ndescription: d\n---\n",
        );
        write(
            tmp.path(),
            "café/SKILL.md",
            "---\ndescription: composed\n---\n",
        );
        let st = store(tmp.path());
        // The folder is not a skill, and it is still walked: a name the store
        // cannot use says nothing about what lives under it (Go `canScanChildDir`).
        assert_eq!(
            st.list()
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["café", "inner", "pdf"]
        );

        write(
            tmp.path(),
            "cafe\u{301}/SKILL.md",
            "---\ndescription: other spelling\n---\n",
        );
        let names: Vec<String> = st.list().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["café", "inner", "pdf"]);
        assert!(st.read("cafe\u{301}").is_ok());
    }

    #[test]
    fn a_name_that_cannot_be_told_apart_carries_an_identity() {
        let tmp = tempfile::tempdir().expect("root");
        write(tmp.path(), "pdf/SKILL.md", PDF);
        let st = store(tmp.path());
        assert_eq!(
            st.read("not a name").unwrap_err(),
            SkillLookup::InvalidName {
                name: "not a name".into()
            }
        );
        assert_eq!(
            st.read("absent").unwrap_err(),
            SkillLookup::NotFound {
                name: "absent".into()
            }
        );
        assert!(st.read("pdf").is_ok());
        assert!(st.resolve_slash("/pdf").is_some());
        assert!(st.resolve_slash("pdf:extra").is_none());
    }

    #[test]
    fn the_descriptive_fields_arrive_as_written_and_bounded() {
        let tmp = tempfile::tempdir().expect("root");
        write(
            tmp.path(),
            "spec/SKILL.md",
            "---\ndescription: d\nlicense: MIT\ncompatibility: needs git\nmetadata:\n  author: acme\n  nested:\n    deep: yes\n---\n",
        );
        write(
            tmp.path(),
            "long/SKILL.md",
            &format!("---\ndescription: d\nlicense: {}\n---\n", "x".repeat(300)),
        );
        let listed = store(tmp.path()).list();
        let spec = listed.iter().find(|s| s.name == "spec").unwrap();
        assert_eq!(spec.license, "MIT");
        assert_eq!(spec.compatibility, "needs git");
        assert_eq!(spec.metadata["author"], "acme");
        assert!(!spec.metadata.contains_key("nested"));
        let long = listed.iter().find(|s| s.name == "long").unwrap();
        assert_eq!(long.license.graphemes(true).count(), SPEC_LICENSE_MAX);
        assert!(long.license.ends_with('…'));
    }

    /// The bound is in clusters, so a flag, a family, or a base with its mark is
    /// never cut in half, and a budget of one holds a cluster rather than an
    /// ellipsis alone.
    #[test]
    fn a_bound_counts_grapheme_clusters() {
        assert_eq!(clip("🇦🇵🇳🇿x", 2), "🇦🇵…");
        assert_eq!(clip("🇦🇵🇳🇿x", 1), "🇦🇵");
        assert_eq!(clip("👨‍👩‍👧xy", 2), "👨‍👩‍👧…");
        assert_eq!(clip("a\u{301}bc", 2), "a\u{301}…");
        assert_eq!(clip("ab", 5), "ab");
    }

    /// The workspace scratch convention: a repo-local target directory, so a
    /// test that walks real roots writes nowhere inside a source tree.
    fn scratch(tag: &str) -> tempfile::TempDir {
        let base =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
        std::fs::create_dir_all(&base).expect("create test-tmp base");
        tempfile::Builder::new()
            .prefix(&format!(".tmpskill-{tag}"))
            .tempdir_in(&base)
            .expect("create test temp dir")
    }

    fn row_of(rec: &SkillRecord) -> serde_json::Value {
        serde_json::to_value(crate::adapters::SkillEntry::from_record(rec))
            .expect("a row serializes")
    }

    #[test]
    fn a_skill_discovered_on_disk_reaches_the_row_in_the_names_the_shell_reads() {
        let tmp = scratch("row");
        write(
            tmp.path(),
            "audit/SKILL.md",
            "---\ndescription: Reads the tree\nrunAs: subagent\nread-only: true\nallowed-tools: [read_file, grep]\nlicense: MIT\ncompatibility: needs git\nmetadata:\n  author: acme\n---\nBody\n",
        );
        let st = SkillStore::new(SkillStoreOptions {
            roots: vec![root(tmp.path())],
            max_depth: MAX_DEPTH_CEILING,
            disabled: static_disabled(&[]),
            // The activation store answers this pair and nothing else
            // (Go `catalog.go:122-125,148`).
            activations: Arc::new(|name| Activation {
                enabled: name != "audit",
                switch_scope: "project".to_owned(),
            }),
        });
        let rec = st.read("audit").expect("discovered from disk");
        let row = row_of(&rec);
        assert_eq!(row["name"], "audit");
        assert_eq!(row["slashName"], "audit");
        assert_eq!(row["subagent"], true);
        assert_eq!(row["readOnly"], true);
        assert_eq!(
            row["allowedTools"],
            serde_json::json!(["read_file", "grep"])
        );
        assert_eq!(row["license"], "MIT");
        assert_eq!(row["compatibility"], "needs git");
        assert_eq!(row["metadata"]["author"], "acme");
        assert_eq!(row["switchScope"], "project");
        assert_eq!(row["enabled"], false);
        assert_eq!(row["scope"], "project");
        assert_eq!(row["path"], rec.path.as_str());
        for snake in [
            "slash_prefix",
            "read_only",
            "allowed_tools",
            "switch_scope",
            "slash_name",
        ] {
            assert!(row.get(snake).is_none(), "{snake} reached the row");
        }
    }

    #[test]
    fn a_declared_null_hide_flag_restricts_where_an_empty_key_does_not() {
        let tmp = scratch("rownull");
        write(
            tmp.path(),
            "bynull/SKILL.md",
            "---\ndescription: d\ndisable-model-invocation: null\n---\n",
        );
        write(
            tmp.path(),
            "byempty/SKILL.md",
            "---\ndescription: d\ndisable-model-invocation:\n---\n",
        );
        write(
            tmp.path(),
            "byfalse/SKILL.md",
            "---\ndescription: d\ndisable-model-invocation: false\n---\n",
        );
        write(
            tmp.path(),
            "typed/SKILL.md",
            "---\ndescription: d\nuser-invocable: false\n---\n",
        );
        write(
            tmp.path(),
            "typenull/SKILL.md",
            "---\ndescription: d\nuser-invocable: null\n---\n",
        );
        let st = store(tmp.path());
        let row = |name: &str| row_of(&st.read(name).expect("discovered from disk"));
        // A written null is a declaration; a bare key is not one, so the row
        // that read them alike would hide a skill nobody restricted (EXT-048).
        assert_eq!(row("bynull")["manual"], true);
        assert!(row("byempty").get("manual").is_none());
        assert!(row("byfalse").get("manual").is_none());
        // The typed name disappears on a refusal the author stated, not on a
        // value the store had to decide for itself (Go `catalog.go:126-129`).
        assert!(row("typed").get("slashName").is_none());
        assert_eq!(row("typenull")["slashName"], "typenull");
    }
}
