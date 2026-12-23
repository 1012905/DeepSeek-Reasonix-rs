//! User config save-by-patch (CONFIG-030, `docs/contracts/config.md` §15.5).
//!
//! Parity target: `internal/contract/config/preserve.go` plus
//! `preserve_known.go`. A user-scope save rewrites only the keys whose rendered
//! value changed and keeps every other byte, including comments, so a hand
//! written config survives a settings change it did not ask for.
//!
//! # Adaptations to the Rust schema
//!
//! The reference learns which keys a table's `Config` type decodes through Go
//! reflection (`knownKeysAt`). The Rust `Config` is `Deserialize`-only, so this
//! module treats the decoded user render as the known-key set: an entry the
//! render writes is carried as a known field, one it never writes is treated
//! as passthrough. The reflection-accurate per-field set is a wiring wip until
//! the schema carries a key inventory.
//!
//! The reference also re-encodes the struct (`encodeConfigTree`) to tell apart
//! values the render writes alike; the Rust `Config` has no serializer, so the
//! raw side mirrors the decoded render. The extra raw-side distinction is a
//! wip alongside the serializer.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use chrono::Utc;
use reasonix_core::fileencoding::read_file_utf8;
use toml::Value;
use toml::map::Map;

use crate::delta::LayerDelta;
use crate::merge::{DeclaredLists, EntrySource, merge_plugins, merge_providers};
use crate::model::Config;
use crate::render_scope::{RenderScope, render_toml_for_scope};
use crate::retired::{RETIRED_KEY_SETS, strip_toml_key_lines};
use crate::toml_doc::{TomlDoc, TomlPath, parse_toml_doc};
use crate::write::write_config_file_resolved;

/// Decoded TOML tree: a table's keys to their decoded values.
type Tree = Map<String, Value>;

/// Why a user-scope save was refused (`preserve.go renderLoadError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PreserveError {
    /// The rendered settings do not load; the hand-written file is left
    /// unchanged (`"config %s: rendered settings do not load, file left
    /// unchanged: %w"`).
    #[error("config {path}: rendered settings do not load, file left unchanged: {message}")]
    RenderLoad {
        /// The resolved config path the save targeted.
        path: String,
        /// The underlying render-load failure.
        message: String,
    },
    /// The atomic write of the chosen body failed.
    #[error("write user config: {0}")]
    Write(String),
}

/// The body a save puts in the user config, with the new-file signal the
/// reference returns alongside it (`preserve.go userConfigBody`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserConfigBody {
    /// The TOML bytes to write.
    pub body: String,
    /// True when the target did not exist, so the caller records the desktop
    /// posture release marker.
    pub new_file: bool,
}

// ---------------------------------------------------------------------------
// Strict text load (preserve.go loadUserConfigBytes).
// ---------------------------------------------------------------------------

/// Decodes one TOML text onto built-in defaults, refusing a file that does not
/// parse rather than merging a half-read one. The provider and plugin lists are
/// re-merged by name the way the layered load does.
fn load_user_config_text(text: &str) -> Result<Config, String> {
    let delta: LayerDelta = toml::from_str(text).map_err(|error| error.to_string())?;
    let mut config = Config::builtin_defaults();
    delta.apply(&mut config, false);
    let declared = DeclaredLists::from_delta(&delta);
    if declared.providers_defined {
        config.providers.clone_from(&declared.providers);
    }
    config.plugins = merge_plugins(&[(EntrySource::User, declared.plugins)]);
    let merged = merge_providers(&[(EntrySource::User, config.providers.clone())]);
    config.providers = merged.providers;
    Ok(config)
}

// ---------------------------------------------------------------------------
// Decoded-tree comparison (preserve.go sameValue, sameUserRender).
// ---------------------------------------------------------------------------

/// Reflective equality over a decoded TOML tree, except NaN equals NaN: a
/// float the file holds as `nan` is the same value on both sides
/// (`preserve.go sameValue`).
pub fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Float(x), Value::Float(y)) => x == y || (x.is_nan() && y.is_nan()),
        (Value::Table(x), Value::Table(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(key, value)| y.get(key).is_some_and(|other| same_value(value, other)))
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|(left, right)| same_value(left, right))
        }
        _ => a == b,
    }
}

fn same_value_opt(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (Some(left), Some(right)) => same_value(left, right),
        (None, None) => true,
        _ => false,
    }
}

fn same_array_opt(a: Option<&[Value]>, b: Option<&[Value]>) -> bool {
    match (a, b) {
        (Some(left), Some(right)) => {
            same_value(&Value::Array(left.to_vec()), &Value::Array(right.to_vec()))
        }
        (None, None) => true,
        _ => false,
    }
}

/// Whether two configs render to the same user-scope tree
/// (`preserve.go sameUserRender`).
pub fn same_user_render(a: &Config, b: &Config) -> bool {
    let left = render_toml_for_scope(a, RenderScope::User, "");
    let right = render_toml_for_scope(b, RenderScope::User, "");
    let Some(left) = decode_toml_tree(&left) else {
        return false;
    };
    let Some(right) = decode_toml_tree(&right) else {
        return false;
    };
    same_value(&Value::Table(left), &Value::Table(right))
}

// ---------------------------------------------------------------------------
// Render decode with the eight-round refused-line skip (preserve.go
// decodeRenderTree, decodeTOMLTree).
// ---------------------------------------------------------------------------

/// Decodes a render, setting aside each line the decoder refuses (such as a
/// float the renderer spells NaN). `skipped` lists those lines so a caller can
/// require both sides of a save to have set aside the same ones. Fails closed
/// when the decoder reports a failure this cannot locate on a line. The third
/// return mirrors the reference's `ok` flag and is always `true` on `Some`.
fn decode_render_tree(text: &str) -> Option<(Tree, Vec<String>, bool)> {
    let mut lines: Vec<String> = text
        .split_inclusive('\n')
        .map(|line| line.to_owned())
        .collect();
    let mut skipped: Vec<String> = Vec::new();

    for _ in 0..8 {
        let joined = lines.concat();
        match toml::from_str::<Value>(&joined) {
            Ok(Value::Table(tree)) => return Some((tree, skipped, true)),
            Ok(_) => return None,
            Err(error) => {
                let span = error.span()?;
                let line = line_at_offset(&joined, span.start);
                if line < 1 || line > lines.len() {
                    return None;
                }
                skipped.push(lines[line - 1].clone());
                lines[line - 1] = "\n".to_owned();
            }
        }
    }
    None
}

/// Decodes a render that must parse; `None` when it does not.
fn decode_toml_tree(text: &str) -> Option<Tree> {
    match toml::from_str::<Value>(text) {
        Ok(Value::Table(tree)) => Some(tree),
        Ok(_) | Err(_) => None,
    }
}

/// `encodeConfigTree` stand-in for the raw side of a patch: the fresh render
/// with the renderer's `NaN` spelling read as TOML's `nan`. A NaN-priced
/// provider must still be comparable key by key, or a save rewrites its whole
/// `[[providers]]` block from the render and loses the lowercase line the
/// decoder accepted.
fn decode_toml_tree_lenient(text: &str) -> Option<Tree> {
    if let Some(tree) = decode_toml_tree(text) {
        return Some(tree);
    }
    decode_toml_tree(&lowercase_nan_tokens(text))
}

/// Rewrites bare `NaN` tokens outside TOML strings to `nan`. Rust's float
/// formatting spells NaN `NaN`; TOML only accepts the lowercase form.
fn lowercase_nan_tokens(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0usize;
    let mut quote: Option<char> = None;
    while index < chars.len() {
        let ch = chars[index];
        if let Some(delimiter) = quote {
            out.push(ch);
            if delimiter == '"'
                && ch == '\\'
                && let Some(next) = chars.get(index + 1)
            {
                out.push(*next);
                index += 2;
                continue;
            }
            if ch == delimiter {
                quote = None;
            }
            index += 1;
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            out.push(ch);
            index += 1;
            continue;
        }
        if ch == 'N'
            && chars
                .get(index..index + 3)
                .is_some_and(|slice| slice == ['N', 'a', 'N'])
        {
            let previous = index.checked_sub(1).and_then(|at| chars.get(at));
            let next = chars.get(index + 3);
            let boundary_before = previous.is_none_or(|value| !is_word_char(*value));
            let boundary_after = next.is_none_or(|value| !is_word_char(*value));
            if boundary_before && boundary_after {
                out.push_str("nan");
                index += 3;
                continue;
            }
        }
        out.push(ch);
        index += 1;
    }
    out
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// 1-based line number holding byte `offset` (`toml.Position.Line`).
fn line_at_offset(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].matches('\n').count() + 1
}

// ---------------------------------------------------------------------------
// Retired keys stripped from a saved body (preserve.go retiredUserConfigKeys).
// ---------------------------------------------------------------------------

/// Drops the five retired key sets plus `agent.auto_plan` /
/// `agent.auto_plan_classifier` from the patched text, in the reference order.
fn strip_retired_keys(text: &str) -> String {
    let mut out = text.to_owned();
    for set in RETIRED_KEY_SETS.iter() {
        let (next, _) = strip_toml_key_lines(&out, set.section, set.keys);
        out = next;
    }
    let (next, _) = strip_toml_key_lines(&out, "agent", &["auto_plan", "auto_plan_classifier"]);
    next
}

// ---------------------------------------------------------------------------
// Backup of the prior bytes (preserve.go keepPriorUserConfig).
// ---------------------------------------------------------------------------

/// Keeps the prior bytes beside the new file at `<resolved>.rewrite-<timestamp>`
/// with the user-config permission. A backup failure is warned, not fatal; this
/// crate has no logger sink yet, so the warning is recorded by dropping the
/// error here the way the reference drops a backup write failure.
fn keep_prior_user_config(resolved: &Path, raw: &[u8]) -> Option<PathBuf> {
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let backup = PathBuf::from(format!("{}.rewrite-{}", resolved.display(), stamp));
    write_config_file_resolved(&backup, raw, true)
        .map(|()| backup)
        .ok()
}

// ---------------------------------------------------------------------------
// Patch machinery (preserve.go patchUserConfig and the configPatch methods).
// ---------------------------------------------------------------------------

/// One side of a save at one path: its value as rendered, and as the struct
/// encodes it. The Rust raw side mirrors the render decode (see module note).
#[derive(Debug, Clone, Default)]
struct Side {
    shown: Option<Value>,
    raw: Option<Value>,
}

impl Side {
    fn at(&self, key: &str) -> Side {
        let shown = self
            .shown
            .as_ref()
            .and_then(Value::as_table)
            .and_then(|map| map.get(key))
            .cloned();
        let raw = self
            .raw
            .as_ref()
            .and_then(Value::as_table)
            .and_then(|map| map.get(key))
            .cloned();
        Side { shown, raw }
    }

    fn shown_table(&self) -> Option<&Tree> {
        self.shown.as_ref().and_then(Value::as_table)
    }

    fn shown_array(&self) -> Option<&[Value]> {
        self.shown
            .as_ref()
            .and_then(Value::as_array)
            .map(AsRef::as_ref)
    }

    fn raw_array(&self) -> Option<&[Value]> {
        self.raw
            .as_ref()
            .and_then(Value::as_array)
            .map(AsRef::as_ref)
    }
}

fn sorted_union(left: Option<&Tree>, right: Option<&Tree>) -> Vec<String> {
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    if let Some(map) = left {
        keys.extend(map.keys().map(String::as_str));
    }
    if let Some(map) = right {
        keys.extend(map.keys().map(String::as_str));
    }
    keys.iter().map(|key| (*key).to_owned()).collect()
}

fn tree_at<'a>(tree: &'a Tree, path: &TomlPath) -> Option<&'a Tree> {
    let mut current: Option<&'a Tree> = Some(tree);
    for key in path.segment_keys() {
        let value = current?.get(key)?;
        current = value.as_table();
    }
    current
}

/// Applies to `text` what separates `next` from `base`: the keys their renders
/// disagree on, and the keys `next` changed that it never renders. `lossy`
/// reports that an entry the file held could not be carried.
fn patch_user_config(text: &str, base: &Config, next: &Config) -> (String, bool, bool) {
    let base_render = render_toml_for_scope(base, RenderScope::User, "");
    let next_render = render_toml_for_scope(next, RenderScope::User, "");
    let Some(mut doc) = parse_toml_doc(text) else {
        return (String::new(), false, false);
    };
    let Some(rendered) = parse_toml_doc(&next_render) else {
        return (String::new(), false, false);
    };
    let Some((before, skipped_before, _)) = decode_render_tree(&base_render) else {
        return (String::new(), false, false);
    };
    let Some((after, skipped_after, _)) = decode_render_tree(&next_render) else {
        return (String::new(), false, false);
    };
    if skipped_before != skipped_after {
        return (String::new(), false, false);
    }

    let was = decode_toml_tree_lenient(&base_render);
    let now = decode_toml_tree_lenient(&next_render);

    let mut patch = ConfigPatch {
        doc: &mut doc,
        rendered: &rendered,
        rendered_tree: &after,
        broken: false,
        lossy: false,
    };
    patch.table(
        &TomlPath::default(),
        &Side::at_root(Some(&before), was.as_ref()),
        &Side::at_root(Some(&after), now.as_ref()),
    );
    if let (Some(was), Some(now)) = (&was, &now) {
        patch.drop_unrendered(&TomlPath::default(), was, now, &after);
    }
    patch.finish()
}

impl Side {
    fn at_root(shown: Option<&Tree>, raw: Option<&Tree>) -> Side {
        Side {
            shown: shown.cloned().map(Value::Table),
            raw: raw.cloned().map(Value::Table),
        }
    }
}

struct ConfigPatch<'a> {
    doc: &'a mut TomlDoc,
    rendered: &'a TomlDoc,
    rendered_tree: &'a Tree,
    broken: bool,
    lossy: bool,
}

impl<'a> ConfigPatch<'a> {
    fn finish(self) -> (String, bool, bool) {
        if self.doc.broken || self.broken {
            return (String::new(), false, false);
        }
        (self.doc.to_string(), true, self.lossy)
    }

    fn table(&mut self, path: &TomlPath, before: &Side, after: &Side) {
        let shown_before = before.shown_table();
        let shown_after = after.shown_table();
        for key in sorted_union(shown_before, shown_after) {
            let was = shown_before.and_then(|map| map.get(&key));
            let now = shown_after.and_then(|map| map.get(&key));
            match (was.is_some(), now.is_some()) {
                (true, false) => self.remove(path, &key),
                (_, true) if self.rendered_as_line(path, &key) => {
                    let same_shown = same_value_opt(was, now);
                    let same_raw =
                        same_value_opt(before.at(&key).raw.as_ref(), after.at(&key).raw.as_ref());
                    if same_shown && same_raw {
                        continue;
                    }
                    self.drop_tables(|block| block.under(&path.child(&key)));
                    self.set_from_render(path, &key);
                }
                _ => self.nested(path, &key, before.at(&key), after.at(&key)),
            }
        }
    }

    fn nested(&mut self, path: &TomlPath, key: &str, was: Side, now: Side) {
        let block = self.doc.block(path);
        let mut carry: Option<Tree> = None;
        let mut was = was;
        if self.doc.key(block, key).is_some() {
            carry = Some(self.inline_unknown(path, key));
            self.doc.remove_key(path, key);
            was = Side::default();
        }
        match &now.shown {
            Some(Value::Table(value)) => {
                let prev = was.shown_table();
                let same = match (prev, Some(value)) {
                    (Some(p), Some(n)) => {
                        same_value(&Value::Table(p.clone()), &Value::Table(n.clone()))
                    }
                    (None, None) => true,
                    _ => false,
                };
                let child = path.child(key);
                if !self.doc.has_table(&child) && !same {
                    self.insert_from_render(&child);
                } else {
                    self.table(&child, &was, &now);
                }
                if let Some(carry) = carry {
                    self.carry_inline(&child, carry);
                }
            }
            Some(Value::Array(_)) => self.array(&path.child(key), &was, &now),
            _ => self.broken = true,
        }
    }

    fn array(&mut self, path: &TomlPath, before: &Side, after: &Side) {
        let shown_before = before.shown_array();
        let shown_after = after.shown_array();
        let raw_before = before.raw_array();
        let raw_after = after.raw_array();
        if same_array_opt(shown_before, shown_after) && same_array_opt(raw_before, raw_after) {
            return;
        }
        let (raw_was, raw_was_ok) = elements_by_identity(raw_before);
        let (raw_now, raw_now_ok) = elements_by_identity(raw_after);
        let (was, ok_before) = elements_by_identity(shown_before);
        let (now, ok_after) = elements_by_identity(shown_after);
        if !raw_was_ok || !raw_now_ok || !ok_before || !ok_after {
            self.replace_array(path, &was, &now);
            return;
        }

        let changed = |id: &str| -> bool {
            match now.get(id) {
                Some(next) => {
                    !same_value(was.get(id).unwrap_or(next), next)
                        || !same_value_opt(raw_was.get(id), raw_now.get(id))
                }
                None => true,
            }
        };

        let (ids, named) = self.doc_element_ids(path);
        if ids.is_empty()
            || !named
            || !doc_holds_changed(&ids, &was, changed)
            || !keeps_order(&ids, &was, shown_after)
        {
            self.replace_array(path, &was, &now);
            return;
        }

        let gone: BTreeSet<String> = was
            .keys()
            .filter(|id| !now.contains_key(*id))
            .map(|id| path.element(id).string())
            .collect();
        if !gone.is_empty() {
            self.doc
                .remove_tables(|block| gone.contains(&block.prefix(path.len()).string()));
        }

        let Some(after_list) = shown_after else {
            self.broken = true;
            return;
        };
        for (index, next) in after_list.iter().enumerate() {
            let Some(table) = next.as_table() else {
                self.broken = true;
                return;
            };
            let Some(name) = table.get("name").and_then(|value| value.as_str()) else {
                self.broken = true;
                return;
            };
            let id = format!("name={name}");
            if was.contains_key(&id) && !changed(&id) {
                continue;
            }
            let element = path.element(&id);
            if self.doc.block(&element) < 0 {
                let before_block = self.next_block_in(path, &after_list[index + 1..]);
                self.insert_element(&element, before_block);
                continue;
            }
            let before_side = Side {
                shown: was.get(&id).cloned(),
                raw: raw_was.get(&id).cloned(),
            };
            let after_side = Side {
                shown: Some(next.clone()),
                raw: raw_now.get(&id).cloned(),
            };
            self.table(&element, &before_side, &after_side);
        }
    }

    fn replace_array(&mut self, path: &TomlPath, was: &Tree, now: &Tree) {
        let extras = self.element_extras(path);
        let region = self.rendered.region(|block| block.under(path));
        self.doc.remove_tables(|block| block.under(path));
        if !region.is_empty() {
            self.doc
                .insert_region(path, region.trim_start_matches('\n'));
        }
        // An entry the save could not carry onto a rendered element is lossy.
        for (id, count) in extras {
            let deleted = was.contains_key(&id);
            let kept = now.contains_key(&id);
            if count > 0 && (kept || !deleted) {
                self.lossy = true;
            }
        }
    }

    fn drop_unrendered(&mut self, path: &TomlPath, was: &Tree, now: &Tree, rendered: &Tree) {
        for key in sorted_union(Some(was), Some(now)) {
            if !rendered.contains_key(&key) {
                if !same_value_opt(was.get(&key), now.get(&key)) {
                    self.remove(path, &key);
                }
                continue;
            }
            if let (Some(was_table), Some(now_table)) = (
                was.get(&key).and_then(|value| value.as_table()),
                now.get(&key).and_then(|value| value.as_table()),
            ) && let Some(shown_table) = rendered.get(&key).and_then(|value| value.as_table())
            {
                self.drop_unrendered(&path.child(&key), was_table, now_table, shown_table);
            }
        }
    }

    fn remove(&mut self, path: &TomlPath, key: &str) {
        if !self.inline_unknown(path, key).is_empty() {
            self.lossy = true;
        }
        self.doc.remove_key(path, key);
        self.drop_tables(|block| block.under(&path.child(key)));
    }

    fn drop_tables(&mut self, matches: impl Fn(&TomlPath) -> bool) {
        self.doc.remove_tables(matches);
    }

    fn rendered_as_line(&self, path: &TomlPath, key: &str) -> bool {
        self.rendered.key(self.rendered.block(path), key).is_some()
    }

    fn set_from_render(&mut self, path: &TomlPath, key: &str) {
        let Some(k) = self.rendered.key(self.rendered.block(path), key).cloned() else {
            self.broken = true;
            return;
        };
        let body = self.rendered.lines[k.first..=k.last].concat();
        self.doc.set_key(path, key, &body);
    }

    fn insert_from_render(&mut self, path: &TomlPath) {
        let region = self.rendered.region(|block| block.under(path));
        if region.is_empty() {
            return;
        }
        self.doc
            .insert_region(path, region.trim_start_matches('\n'));
    }

    /// Whether `key` is a field the schema declares at `table_path`, or — for
    /// a table the schema registry does not name — a key the current render
    /// writes. The schema half is the reference's reflected `knownKeysAt`
    /// (preserve.go); the render half keeps unported sections behaving exactly
    /// as before this registry existed.
    fn schema_knows(&self, table_path: &TomlPath, key: &str) -> bool {
        if let Some(known) = crate::known_keys::key_is_known(table_path, key) {
            return known;
        }
        tree_at(self.rendered_tree, table_path).is_some_and(|table| table.contains_key(key))
    }

    fn inline_unknown(&mut self, path: &TomlPath, key: &str) -> Tree {
        let block = self.doc.block(path);
        if self.doc.key(block, key).is_none() {
            return Tree::new();
        }
        let Some(value) = self.doc.key_value(block as usize, key) else {
            return Tree::new();
        };
        let table_path = path.child(key);
        let mut out = Tree::new();
        match value {
            Value::Table(map) => {
                for (entry_key, entry_value) in &map {
                    if self.schema_knows(&table_path, entry_key) {
                        continue;
                    }
                    if is_scalar(entry_value) {
                        out.insert(entry_key.clone(), entry_value.clone());
                    } else {
                        self.lossy = true;
                    }
                }
            }
            Value::Array(_) => self.lossy = true,
            _ => {}
        }
        out
    }

    fn carry_inline(&mut self, path: &TomlPath, carry: Tree) {
        for key in carry.keys() {
            let value = &carry[key];
            if let Some(line) = toml_key_line(key, value) {
                self.doc.set_key(path, key, &line);
            }
        }
    }

    fn doc_element_ids(&self, path: &TomlPath) -> (Vec<String>, bool) {
        let probe = path.element("x");
        let mut ids = Vec::new();
        let mut named = true;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for block in &self.doc.blocks[1..] {
            if !block.path.same_array(&probe) {
                continue;
            }
            let id = block.path.last_elem().to_owned();
            if id.starts_with('#') || seen.contains(&id) {
                named = false;
            }
            seen.insert(id.clone());
            ids.push(id);
        }
        (ids, named)
    }

    fn next_block_in(&self, path: &TomlPath, rest: &[Value]) -> i32 {
        for element in rest {
            let Some(table) = element.as_table() else {
                continue;
            };
            let Some(name) = table.get("name").and_then(|value| value.as_str()) else {
                continue;
            };
            let element_path = path.element(&format!("name={name}"));
            let block = self.doc.block(&element_path);
            if block >= 0 {
                return block;
            }
        }
        -1
    }

    fn insert_element(&mut self, element: &TomlPath, before: i32) {
        if before < 1 {
            self.insert_from_render(element);
            return;
        }
        let region = self.rendered.region(|block| block.under(element));
        if region.is_empty() {
            return;
        }
        let previous = &self.doc.blocks[before as usize - 1];
        let mut at = previous.header + 1;
        if let Some(last) = previous.keys.last() {
            at = (last.last + 1) as i32;
        }
        self.doc.splice(at as usize, 0, &region);
    }

    /// Counts the unknown keys each text element holds, by element identity.
    /// Whole-array rewrites carry these onto the rendered element of the same
    /// name; an unmatched one marks the patch lossy.
    fn element_extras(&self, path: &TomlPath) -> BTreeMap<String, usize> {
        let probe = path.element("x");
        let mut extras: BTreeMap<String, usize> = BTreeMap::new();
        for block in &self.doc.blocks {
            if block.path.len() < path.len() || !block.path.prefix(path.len()).same_array(&probe) {
                continue;
            }
            let id = block.path.last_elem().to_owned();
            let unknown = block
                .keys
                .iter()
                .filter(|key| !self.schema_knows(&block.path, &key.key))
                .count();
            if unknown > 0 {
                *extras.entry(id).or_insert(0) += unknown;
            }
        }
        extras
    }
}

fn is_scalar(value: &Value) -> bool {
    !matches!(value, Value::Table(_) | Value::Array(_))
}

fn elements_by_identity(list: Option<&[Value]>) -> (Tree, bool) {
    let Some(list) = list else {
        return (Tree::new(), false);
    };
    let mut out: Tree = Tree::new();
    for element in list {
        let Some(table) = element.as_table() else {
            return (Tree::new(), false);
        };
        let Some(name) = table.get("name").and_then(|value| value.as_str()) else {
            return (Tree::new(), false);
        };
        if name.is_empty() {
            return (Tree::new(), false);
        }
        let id = format!("name={name}");
        if out.contains_key(&id) {
            return (Tree::new(), false);
        }
        out.insert(id, element.clone());
    }
    (out, true)
}

fn doc_holds_changed(ids: &[String], was: &Tree, changed: impl Fn(&str) -> bool) -> bool {
    let in_doc: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
    for id in was.keys() {
        if changed(id) && !in_doc.contains(id.as_str()) {
            return false;
        }
    }
    true
}

fn keeps_order(ids: &[String], was: &Tree, next: Option<&[Value]>) -> bool {
    let Some(next) = next else {
        return false;
    };
    let at: BTreeMap<&str, usize> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| (id.as_str(), index))
        .collect();
    let mut last: i32 = -1;
    for element in next {
        let Some(table) = element.as_table() else {
            return false;
        };
        let Some(name) = table.get("name").and_then(|value| value.as_str()) else {
            return false;
        };
        let id = format!("name={name}");
        let Some(&index) = at.get(id.as_str()) else {
            continue;
        };
        if !was.contains_key(&id) {
            continue;
        }
        if (index as i32) < last {
            return false;
        }
        last = index as i32;
    }
    true
}

/// Encodes one entry as a single `key = value` line, when the encoder produces
/// one line that is not a table header (`preserve.go tomlKeyLine`).
fn toml_key_line(key: &str, value: &Value) -> Option<String> {
    let mut map = Tree::new();
    map.insert(key.to_owned(), value.clone());
    let encoded = toml::to_string(&map).ok()?;
    let line = encoded.trim_end_matches('\n');
    if line.contains('\n') || line.starts_with('[') {
        None
    } else {
        Some(line.to_owned())
    }
}

// ---------------------------------------------------------------------------
// Save entry points (preserve.go userConfigBody, writeUserConfig).
// ---------------------------------------------------------------------------

/// What a save writes to the user config at `resolved`: the existing text with
/// only the changed keys rewritten, or, when that cannot be shown to load as
/// `cfg`, the whole render. A body that does not load is never returned.
pub fn user_config_body(
    cfg: &Config,
    logical: &Path,
    resolved: &Path,
) -> Result<UserConfigBody, PreserveError> {
    let display = logical.to_string_lossy().into_owned();
    let full = render_toml_for_scope(cfg, RenderScope::User, &display);
    let full_loaded = load_user_config_text(&full);

    let raw: Vec<u8>;
    let new_file: bool;
    match read_file_utf8(resolved) {
        Ok(bytes) => {
            raw = bytes;
            new_file = false;
        }
        Err(error) => {
            new_file = error.kind() == io::ErrorKind::NotFound;
            return match &full_loaded {
                Ok(_) => Ok(UserConfigBody {
                    body: full,
                    new_file,
                }),
                Err(message) => Err(PreserveError::RenderLoad {
                    path: resolved.display().to_string(),
                    message: message.clone(),
                }),
            };
        }
    }

    if raw.iter().all(|byte| byte.is_ascii_whitespace()) {
        return match &full_loaded {
            Ok(_) => Ok(UserConfigBody {
                body: full,
                new_file,
            }),
            Err(message) => Err(PreserveError::RenderLoad {
                path: resolved.display().to_string(),
                message: message.clone(),
            }),
        };
    }

    let text = String::from_utf8_lossy(&raw).into_owned();
    // preserve.go:35-37 loads the file and runs the edit normalizers before
    // diffing it: a key the normalizer retires must not look like a change the
    // save has to remove from the file (which would take sibling keys with it).
    let mut base = match load_user_config_text(&text) {
        Ok(base) => base,
        Err(_) => {
            return match &full_loaded {
                Ok(_) => Ok(UserConfigBody {
                    body: full,
                    new_file: false,
                }),
                Err(message) => Err(PreserveError::RenderLoad {
                    path: resolved.display().to_string(),
                    message: message.clone(),
                }),
            };
        }
    };
    crate::edit_load::normalize_config_for_edit(&mut base);

    let (patched, ok, lossy) = patch_user_config(&text, &base, cfg);
    let patched = strip_retired_keys(&patched);

    if ok && let Ok(mut loaded) = load_user_config_text(&patched) {
        // preserve.go:44 loads the patched bytes through the same edit
        // normalizers before comparing renders; comparing unnormalized bytes
        // would reject a patch that leaves a normalizable spelling in place.
        crate::edit_load::normalize_config_for_edit(&mut loaded);
        let same = match &full_loaded {
            Ok(full) => same_user_render(&loaded, full),
            Err(_) => false,
        };
        // preserve.go:33-46 accepts a patch even when the full render carries
        // a line the decoder refuses (a NaN spelling), provided the reloaded
        // config renders back to that exact full text.
        let render_equal = render_toml_for_scope(&loaded, RenderScope::User, &display) == full;
        if same || render_equal {
            if lossy {
                keep_prior_user_config(resolved, &raw);
            }
            return Ok(UserConfigBody {
                body: patched,
                new_file: false,
            });
        }
    }

    match &full_loaded {
        Ok(_) => {}
        Err(message) => {
            return Err(PreserveError::RenderLoad {
                path: resolved.display().to_string(),
                message: message.clone(),
            });
        }
    }
    keep_prior_user_config(resolved, &raw);
    Ok(UserConfigBody {
        body: full,
        new_file: false,
    })
}

/// Hands `write` the body a save puts in the user config, and writes nothing
/// when there is no body that loads. A new file records the desktop posture
/// release marker afterwards; a marker failure is warned only.
pub fn write_user_config<F, E>(
    cfg: &Config,
    logical: &Path,
    resolved: &Path,
    write: F,
) -> Result<(), PreserveError>
where
    F: FnOnce(&str) -> Result<(), E>,
    E: std::fmt::Display,
{
    let body = user_config_body(cfg, logical, resolved)?;
    write(&body.body).map_err(|error| PreserveError::Write(error.to_string()))?;
    if body.new_file
        && let Err(error) = crate::posture::mark_desktop_posture_released(logical)
    {
        // The reference warns here; this crate has no logger sink yet.
        let _ = error;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render_scope::RenderScope;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn temp_dir(name: &str) -> TempDir {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
        fs::create_dir_all(&base).expect("create test-tmp base");
        let dir = base.join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch dir");
        tempfile::Builder::new()
            .tempdir_in(&base)
            .expect("create config test temp dir")
    }

    #[test]
    fn nan_equals_nan_and_distinct_floats_differ() {
        let nan = Value::Float(f64::NAN);
        let other_nan = Value::Float(f64::NAN);
        assert!(same_value(&nan, &other_nan));
        assert!(!same_value(&Value::Float(0.5), &Value::Float(0.6)));
    }

    #[test]
    fn a_nan_priced_provider_patches_and_loads_back() {
        let text = "# pricing note\n[[providers]]\nname = \"p1\"\nkind = \"relay\"\nbase_url = \"https://relay.example\"\napi_key_env = \"P1_KEY\"\nprice = { cache_hit = nan, input = 1.0, output = 2.0 }\n";
        let base = load_user_config_text(text).expect("base loads");
        let mut next = base.clone();
        next.providers[0].display_name = "P One".to_owned();
        let (patched, ok, _lossy) = patch_user_config(text, &base, &next);
        assert!(ok, "NaN render must be skippable, not fatal");
        assert!(patched.contains("display_name = \"P One\""));
        assert!(patched.contains("cache_hit = nan"));
        let loaded = load_user_config_text(&patched).expect("patched text loads");
        let full = render_toml_for_scope(&next, RenderScope::User, "");
        assert_eq!(
            render_toml_for_scope(&loaded, RenderScope::User, ""),
            full,
            "reloaded render must equal the full render"
        );
    }

    #[test]
    fn maps_and_arrays_compare_recursively() {
        let left: Value = toml::from_str("theme = \"dark\"\nlist = [1, 2]\n").unwrap();
        let right: Value = toml::from_str("theme = \"dark\"\nlist = [1, 2]\n").unwrap();
        assert!(same_value(&left, &right));
        let other: Value = toml::from_str("theme = \"light\"\nlist = [1, 2]\n").unwrap();
        assert!(!same_value(&left, &other));
    }

    #[test]
    fn retired_keys_are_stripped_while_live_agent_keys_keep() {
        let text = [
            "[agent]\n",
            "max_steps = 10\n",
            "memory_compiler = true\n",
            "soft_compact_ratio = 0.5\n",
            "task_token_budget = 100\n",
            "auto_plan = true\n",
            "auto_plan_classifier = \"x\"\n",
            "temperature = 0.7\n",
            "[secrets]\n",
            "redact_tool_output = true\n",
        ]
        .join("");
        let stripped = strip_retired_keys(&text);
        for retired in [
            "max_steps",
            "memory_compiler",
            "soft_compact_ratio",
            "task_token_budget",
            "auto_plan",
            "auto_plan_classifier",
            "redact_tool_output",
        ] {
            assert!(!stripped.contains(retired), "{retired} should be stripped");
        }
        assert!(stripped.contains("temperature = 0.7"));
    }

    #[test]
    fn a_missing_file_renders_the_template_as_a_new_file() {
        let dir = temp_dir("preserve-new-file");
        let resolved = dir.path().join("config.toml");
        let cfg = Config::builtin_defaults();
        let body = user_config_body(&cfg, &resolved, &resolved).expect("body");
        assert!(body.new_file);
        let expected = render_toml_for_scope(&cfg, RenderScope::User, &resolved.to_string_lossy());
        assert_eq!(body.body, expected);
    }

    #[test]
    fn an_unreadable_file_falls_back_to_the_full_render() {
        let dir = temp_dir("preserve-unreadable");
        let resolved = dir.path().join("config.toml");
        fs::write(&resolved, "future_key = 1\n").unwrap();
        // Make the entry a directory so reading it fails like an unreadable
        // hand-written file; the full render must still be returned when it
        // loads.
        fs::remove_file(&resolved).unwrap();
        fs::create_dir_all(&resolved).unwrap();
        let cfg = Config::builtin_defaults();
        let body = user_config_body(&cfg, &resolved, &resolved).expect("body");
        assert!(!body.new_file);
        assert!(body.body.contains("config_version"));
    }

    #[test]
    fn one_line_change_leaves_other_bytes_identical() {
        let dir = temp_dir("preserve-in-place");
        let resolved = dir.path().join("config.toml");
        let seed = "future_key = 1\nlanguage = \"zh\"\n";
        fs::write(&resolved, seed).unwrap();

        let mut cfg = load_user_config_text(seed).expect("seed loads");
        cfg.language = "ja".to_owned();

        let body = user_config_body(&cfg, &resolved, &resolved).expect("body");
        let expected = seed.replace("language = \"zh\"", "language = \"ja\"");
        assert_eq!(body.body, expected);
        assert!(!body.new_file);
    }

    #[test]
    fn backup_keeps_the_prior_bytes_aside() {
        let dir = temp_dir("preserve-backup");
        let resolved = dir.path().join("config.toml");
        let seed = "future_key = \"kept in the backup\"\n";
        fs::write(&resolved, seed).unwrap();

        let backup = keep_prior_user_config(&resolved, seed.as_bytes()).expect("backup written");
        assert!(
            backup
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("config.toml.rewrite-")
        );
        let kept = fs::read_to_string(backup).unwrap();
        assert_eq!(kept, seed);
    }

    #[test]
    fn an_unknown_scalar_key_survives_a_sibling_change_verbatim() {
        let dir = temp_dir("preserve-unknown-key");
        let resolved = dir.path().join("config.toml");
        let seed = "future_key = \"kept\"\nlanguage = \"zh\"\n";
        fs::write(&resolved, seed).unwrap();

        let mut cfg = load_user_config_text(seed).expect("seed loads");
        cfg.language = "ja".to_owned();

        let body = user_config_body(&cfg, &resolved, &resolved).expect("body");
        assert!(body.body.contains("future_key = \"kept\""));
        assert_eq!(
            body.body,
            seed.replace("language = \"zh\"", "language = \"ja\"")
        );
    }

    #[test]
    fn a_forward_kind_line_is_not_unknown_state_in_the_book() {
        let text = [
            "[remote]\n",
            "[[remote.hosts]]\n",
            "name = \"prod\"\n",
            "host = \"example.com\"\n",
            "\n[[remote.hosts.forwards]]\n",
            "type = \"local\"\n",
            "bind = \"127.0.0.1:1080\"\n",
            "target = \"localhost:80\"\n",
        ]
        .join("");
        let base = load_user_config_text(&text).expect("base loads");
        let mut next = base.clone();
        next.remote.hosts[0].forwards[0].bind = "127.0.0.1:1081".to_owned();
        let (patched, ok, lossy) = patch_user_config(&text, &base, &next);
        assert!(ok, "the forwards edit must patch in place");
        assert!(
            !lossy,
            "every forwards key is schema-declared, so the rewrite carries the block: {patched}"
        );
        assert!(patched.contains("bind = \"127.0.0.1:1081\""));
        assert!(patched.contains("type = \"local\""));
    }

    #[test]
    fn a_failing_write_leaves_the_original_file_untouched() {
        let dir = temp_dir("preserve-write-fail");
        let resolved = dir.path().join("config.toml");
        let seed = "language = \"zh\"\nfuture_key = 1\n";
        fs::write(&resolved, seed).unwrap();

        let mut cfg = load_user_config_text(seed).expect("seed loads");
        cfg.language = "ja".to_owned();

        let result = write_user_config(&cfg, &resolved, &resolved, |_body| -> Result<(), String> {
            Err("disk full".to_owned())
        });
        assert!(result.is_err());
        // The atomic write never ran, so the on-disk bytes are the prior seed.
        assert_eq!(fs::read_to_string(&resolved).unwrap(), seed);
    }
}
