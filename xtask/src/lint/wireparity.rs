//! `wire-parity`: the kernel↔desktop wire contract gate (GO-REMOVAL step G3).
//!
//! Ports `tools/repolint/wireparity.go`. Pairs are declared in
//! `wireparity_table.rs`, never inferred: a spelling match alone does not make
//! a mirrored contract. Field names are the serialized ones — after serde
//! `rename` / `rename_all`, at any field visibility, since a private field is
//! still on the wire — not after the Rust or Go identifier. Two directions are
//! defects: a field the Rust side sends that the mirror cannot read, and one
//! the mirror reads that nothing sends.
//!
//! A declaration whose wire set is not readable from it (`#[serde(flatten)]`, a
//! body with no name on the wire) is reported, never passed: an empty set
//! compared against an empty set is the finding this rule exists to catch.
//!
//! The scanner keeps no parser dependency: it reads the declaration's shape
//! from the source text, the way the Go rule did.
//!
//! A READY row also names the surface that carries its bytes. Two declarations
//! can agree field-for-field while nothing mounted ever sends them, so an
//! unreachable surface is reported beside the shapes.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use super::Finding;
use super::wireparity_table;

pub const RULE: &str = "wire-parity";

/// Where the kernel declares the frame kinds it emits, in iota order.
const KIND_FILE: &str = "Core/crates/contract/src/event.rs";
const KIND_MARKER: &str = "WIRE_NAMES";

/// The modules that write frame kinds, each naming them in a `pub const` so the
/// claim is a declaration rather than a search: a kind in the taxonomy that no
/// producer names is a frame this tree can describe and never send.
const KIND_WRITERS: [&str; 2] = [
    "Core/crates/agent/src/sink.rs",
    "Core/crates/ext/src/uihub.rs",
];

/// The surface a READY row claims carries its bytes to the shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Emitter {
    /// An HTTP route pattern, spelled as the kernel's `.route("…")` literal so
    /// the claim resolves through the mounted inventory `cargo xtask ports`
    /// reads. A family the composition root never merges cannot carry a row.
    Route(&'static str),
    /// An event-wire frame kind: the SSE stream's payload tag, which the ACP
    /// surface projects as its notification for the same turn event.
    Frame(&'static str),
    /// A card assembled by hand rather than serialized from a route body: it
    /// arrives under `frame`, and `site` is the kernel file shaping its bytes.
    Card {
        frame: &'static str,
        site: &'static str,
    },
}

impl Emitter {
    /// The claim as the finding states it.
    fn claim(&self) -> String {
        match self {
            Emitter::Route(pattern) => format!("route {pattern:?}"),
            Emitter::Frame(kind) => format!("frame kind {kind:?}"),
            Emitter::Card { frame, site } => {
                format!("frame kind {frame:?} shaped at {site:?}")
            }
        }
    }
}

/// Why a surface claim does not hold: three absences a reader must not have to
/// tell apart from one another by their sentences.
#[derive(Debug, PartialEq, Eq)]
pub enum SurfaceGap {
    /// The pattern is not in the mounted inventory.
    Unmounted(&'static str),
    /// The kind is not one the kernel declares it emits.
    UnknownKind(&'static str),
    /// The kind is in the taxonomy and no producer module names it.
    Unproduced(&'static str),
    /// The named site never shapes the row's type.
    NoShapeAtSite {
        site: &'static str,
        type_name: String,
    },
    /// The authority could not be read, so the claim is unproven, not false.
    AuthorityUnavailable(&'static str),
}

fn locked<T>(slot: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    slot.lock().ok()
}

/// Routes the assembled router mounts, read through the same walk `cargo xtask
/// ports` reads so the two gates cannot disagree about what is mounted. Cached
/// per root: the table asks once per row and the walk reads every serve source.
fn mounted_routes(root: &Path) -> Result<BTreeSet<String>, ()> {
    static CACHE: Mutex<BTreeMap<String, BTreeSet<String>>> = Mutex::new(BTreeMap::new());
    let key = root.display().to_string();
    if let Some(guard) = locked(&CACHE)
        && let Some(routes) = guard.get(&key)
    {
        return Ok(routes.clone());
    }
    let routes = crate::ports::host_scan(root).map_err(|_| ())?.routes;
    locked(&CACHE).ok_or(())?.insert(key, routes.clone());
    Ok(routes)
}

/// The frame kinds the kernel declares, read out of its own bracket group so a
/// commented-out or quoted copy cannot stand in for the declaration.
fn frame_kinds(root: &Path) -> Result<BTreeSet<String>, ()> {
    static CACHE: Mutex<BTreeMap<String, BTreeSet<String>>> = Mutex::new(BTreeMap::new());
    let key = root.display().to_string();
    if let Some(guard) = locked(&CACHE)
        && let Some(kinds) = guard.get(&key)
    {
        return Ok(kinds.clone());
    }
    let source = fs::read_to_string(root.join(KIND_FILE)).map_err(|_| ())?;
    let group = declared_group(&source, KIND_MARKER).ok_or(())?;
    let kinds: BTreeSet<String> = string_literals(&source[group.0..group.1])
        .into_iter()
        .collect();
    if kinds.is_empty() {
        return Err(());
    }
    locked(&CACHE).ok_or(())?.insert(key, kinds.clone());
    Ok(kinds)
}

/// The frame kinds a kernel module declares it writes: the value of every
/// `pub const …: &str = "…"` in the producer modules.
fn written_kinds(root: &Path) -> Result<BTreeSet<String>, ()> {
    let mut out = BTreeSet::new();
    for file in KIND_WRITERS {
        let source = fs::read_to_string(root.join(file)).map_err(|_| ())?;
        for line in source.lines() {
            let Some(rest) = line.trim_start().strip_prefix("pub const") else {
                continue;
            };
            let Some((_, value)) = rest.split_once("= \"") else {
                continue;
            };
            if let Some(end) = value.find('"') {
                out.insert(value[..end].to_string());
            }
        }
    }
    if out.is_empty() {
        return Err(());
    }
    Ok(out)
}

/// The `[ … ]` group a `const NAME … = [ … ]` declares, as the byte range of its
/// contents. A doc link or a read of the table is not its declaration, so only a
/// `const` heading resolves the authority.
fn declared_group(source: &str, name: &str) -> Option<(usize, usize)> {
    let word = |ch: Option<char>| ch.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let mut at = 0;
    while let Some(start) = find_word(source, name, at) {
        at = start + name.len();
        let left = source[..start].trim_end();
        if !left.ends_with("const") || word(left[..left.len() - 5].chars().next_back()) {
            continue;
        }
        let equals = source[at..].find('=')? + at;
        let open = source[equals..].find('[')? + equals;
        let mut depth = 0usize;
        for (offset, ch) in source[open..].char_indices() {
            match ch {
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((open + 1, open + offset));
                    }
                }
                _ => {}
            }
        }
        return None;
    }
    None
}

/// A standalone identifier at or after `from`, matched outside any surrounding word.
fn find_word(source: &str, want: &str, from: usize) -> Option<usize> {
    let word = |ch: Option<char>| ch.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let mut at = from;
    while let Some(found) = source[at..].find(want) {
        let start = at + found;
        let before = source[..start].chars().next_back();
        let after = source[start + want.len()..].chars().next();
        if !word(before) && !word(after) {
            return Some(start);
        }
        at = start + 1;
    }
    None
}

/// The double-quoted literals in a slice, with the quotes removed.
fn string_literals(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('"') {
        rest = &rest[open + 1..];
        let Some(close) = rest.find('"') else { break };
        out.push(rest[..close].to_string());
        rest = &rest[close + 1..];
    }
    out
}

/// Whether this source shapes `type_name`'s bytes: a struct literal, a generic
/// occurrence, or an ascription. Declaring, importing or naming a type in prose is
/// not handling what arrives as it, so those positions are excluded.
fn shapes_type(source: &str, type_name: &str) -> bool {
    const DECLARATIONS: [&str; 5] = ["struct", "enum", "union", "impl", "type"];
    let word = |ch: Option<char>| ch.is_some_and(|c| c.is_alphanumeric() || c == '_');
    for line in source.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with('*') {
            continue;
        }
        let mut at = 0;
        while let Some(found) = trimmed[at..].find(type_name) {
            let start = at + found;
            let left = trimmed[..start].trim_end();
            let right = trimmed[start + type_name.len()..].trim_start();
            at = start + type_name.len();
            let keyword = left.rsplit(char::is_whitespace).next().unwrap_or("");
            let path = left.ends_with('.') || left.ends_with("::");
            let standalone =
                !word(trimmed[..start].chars().next_back()) && !word(right.chars().next());
            let built = right.starts_with('{') && !DECLARATIONS.contains(&keyword) && !path;
            let marked = left.ends_with("<&")
                || left.ends_with('<')
                || left.ends_with(": &")
                || (left.ends_with(':') && !path);
            if standalone && (built || marked) {
                return true;
            }
        }
    }
    false
}

/// Judge one row's surface claim against the authorities. `None` means the claim
/// holds: something mounted really carries these bytes.
pub fn surface_gap(root: &Path, emitter: &Emitter, type_name: &str) -> Option<SurfaceGap> {
    match emitter {
        Emitter::Route(pattern) => match mounted_routes(root) {
            Err(()) => Some(SurfaceGap::AuthorityUnavailable("mounted-route inventory")),
            Ok(routes) if routes.contains(&crate::ports::canonical(pattern)) => None,
            Ok(_) => Some(SurfaceGap::Unmounted(pattern)),
        },
        Emitter::Frame(kind) => kind_gap(root, kind),
        Emitter::Card { frame, site } => {
            if let Some(gap) = kind_gap(root, frame) {
                return Some(gap);
            }
            match fs::read_to_string(root.join(site)) {
                Err(_) => Some(SurfaceGap::AuthorityUnavailable(site)),
                Ok(source) if shapes_type(&source, type_name) => None,
                Ok(_) => Some(SurfaceGap::NoShapeAtSite {
                    site,
                    type_name: type_name.to_string(),
                }),
            }
        }
    }
}

fn kind_gap(root: &Path, kind: &'static str) -> Option<SurfaceGap> {
    match frame_kinds(root) {
        Err(()) => Some(SurfaceGap::AuthorityUnavailable("frame-kind taxonomy")),
        Ok(kinds) if !kinds.contains(kind) => Some(SurfaceGap::UnknownKind(kind)),
        Ok(_) => match written_kinds(root) {
            Err(()) => Some(SurfaceGap::AuthorityUnavailable("frame-kind writers")),
            Ok(written) if written.contains(kind) => None,
            Ok(_) => Some(SurfaceGap::Unproduced(kind)),
        },
    }
}

/// The surface finding for one row, which is owed whether or not its shapes agree:
/// an agreeing pair on an unmounted surface is the finding this gate exists to
/// catch, and the shapes tell a reader nothing about it.
fn surface_findings(root: &Path, pair: &PairView, emitter: &Emitter) -> Vec<Finding> {
    let Some(gap) = surface_gap(root, emitter, pair.rust_type) else {
        return Vec::new();
    };
    let message = match &gap {
        SurfaceGap::Unmounted(pattern) => format!(
            "{} claims {pattern:?}, which the assembled router does not mount: the pair's \
             shapes agreeing is not a wire",
            pair.rust_type
        ),
        SurfaceGap::UnknownKind(kind) => format!(
            "{} claims frame kind {kind:?}, which the kernel's declared taxonomy does not \
             list",
            pair.rust_type
        ),
        SurfaceGap::Unproduced(kind) => format!(
            "{} claims frame kind {kind:?}, which the taxonomy lists and no producer \
             module names: a describable frame is not a sent one",
            pair.rust_type
        ),
        SurfaceGap::NoShapeAtSite { site, type_name } => format!(
            "{} claims a card shaped at {site:?}, which never handles {type_name} as a value",
            pair.rust_type
        ),
        SurfaceGap::AuthorityUnavailable(authority) => format!(
            "{} claims {} and {authority} cannot be read, so the claim is unproven",
            pair.rust_type,
            emitter.claim()
        ),
    };
    vec![Finding {
        file: pair.rust_file.to_string(),
        line: 1,
        rule: RULE,
        message,
        weight: 1,
    }]
}

/// Wire view of one Rust struct: what it serializes and what it accepts.
#[derive(Default, Clone, PartialEq, Debug)]
struct RustView {
    sends: BTreeSet<String>,
    reads: BTreeSet<String>,
    line: usize,
    /// Set when the declaration cannot yield a wire field set at all.
    blocked: Option<RustBlocked>,
}

/// Why one Rust declaration has no comparable field set. The gate says so
/// instead of comparing an empty set, which would read as a pass.
#[derive(Clone, PartialEq, Debug)]
enum RustBlocked {
    /// `#[serde(flatten)]` inlines another type's names; this declaration alone
    /// does not state the wire set.
    Flatten(String),
    /// A tuple or unit struct: no named field to derive a wire name from.
    NoFields,
    /// Every declared field is skipped, so no name reaches the wire.
    NoWireNames,
}

/// One struct that cannot be compared still owes a reason, not a clean run.
fn blocked_message(type_name: &str, blocked: &RustBlocked) -> String {
    match blocked {
        RustBlocked::Flatten(field) => format!(
            "{type_name} cannot be compared field-for-field: #[serde(flatten)] on {field:?} \
             inlines another type's wire names"
        ),
        RustBlocked::NoFields => {
            format!("{type_name} declares no named fields, so this pair compares nothing")
        }
        RustBlocked::NoWireNames => format!(
            "{type_name} declares no field whose name reaches the wire, so this pair \
             compares nothing"
        ),
    }
}

/// Wire view of one TypeScript declaration.
#[derive(Default, Clone, PartialEq, Debug)]
struct TsView {
    fields: BTreeSet<String>,
    line: usize,
}

// ---- Rust source ------------------------------------------------------------

/// Extract the wire fields of `type_name` from one Rust source file.
fn rust_view(source: &str, type_name: &str) -> Option<RustView> {
    let lines: Vec<&str> = source.split('\n').collect();
    let mut pending_attrs: Vec<String> = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let trimmed = lines[index].trim();
        if let Some(ident) = struct_name(trimmed)
            && ident == type_name
        {
            return parse_rust_struct(&lines, index, &pending_attrs);
        }
        if trimmed.starts_with("#[") {
            let (block, next) = attr_block(&lines, index);
            pending_attrs.push(block);
            index = next;
            continue;
        }
        if !trimmed.starts_with("///") && !trimmed.starts_with("//") && !trimmed.is_empty() {
            pending_attrs.clear();
        }
        index += 1;
    }
    None
}

/// Gather a possibly multi-line `#[...]` attribute block into one string.
fn attr_block(lines: &[&str], start: usize) -> (String, usize) {
    let mut joined = String::new();
    let mut bracket = 0;
    let mut i = start;
    loop {
        let line = lines[i].trim();
        joined.push_str(line);
        bracket += line.matches('[').count();
        bracket -= line.matches(']').count();
        i += 1;
        if bracket == 0 || i >= lines.len() {
            break;
        }
        joined.push(' ');
    }
    (joined, i)
}

fn ident_before_brace(text: &str) -> &str {
    text.split(&['<', ' ', '{', '('][..]).next().unwrap_or("")
}

fn parse_rust_struct(
    lines: &[&str],
    header: usize,
    container_attrs: &[String],
) -> Option<RustView> {
    let rename_all = container_attrs
        .iter()
        .find_map(|attr| serde_attr_value(attr, "rename_all"));
    let mut view = RustView {
        line: header + 1,
        ..Default::default()
    };
    let Some(body) = struct_body_start(lines, header) else {
        view.blocked = Some(RustBlocked::NoFields);
        return Some(view);
    };
    let mut depth = 0;
    let mut started = false;
    let mut declared = 0usize;
    let mut field_attrs: Vec<String> = Vec::new();
    let mut i = body;
    while i < lines.len() {
        let line = lines[i];
        depth += line.matches('{').count();
        depth -= line.matches('}').count();
        if line.contains('{') {
            started = true;
        }
        let trimmed = line.trim();
        if started && trimmed.starts_with("#[") {
            let (block, next) = attr_block(lines, i);
            field_attrs.push(block);
            i = next;
            continue;
        }
        if started {
            if let Some(name) = split_field(line) {
                declared += 1;
                let flattened = field_attrs.iter().any(|a| serde_flag(a, "flatten"));
                // serde's flatten drops the field name from the wire, so the
                // name is neither sent nor read; the set it stands for is unknown.
                if flattened {
                    view.blocked = Some(RustBlocked::Flatten(name));
                } else {
                    let wire = field_wire_name(&field_attrs, &rename_all, &name);
                    let skip = field_attrs.iter().any(|a| serde_flag(a, "skip"));
                    let skip_ser = field_attrs
                        .iter()
                        .any(|a| serde_flag(a, "skip_serializing"));
                    let skip_deser = field_attrs
                        .iter()
                        .any(|a| serde_flag(a, "skip_deserializing"));
                    if !skip {
                        if !skip_ser {
                            view.sends.insert(wire.clone());
                        }
                        if !skip_deser {
                            view.reads.insert(wire);
                        }
                    }
                }
                field_attrs.clear();
            } else if !trimmed.starts_with("///")
                && !trimmed.starts_with("//")
                && !trimmed.is_empty()
            {
                field_attrs.clear();
            }
        }
        if started && depth == 0 {
            break;
        }
        i += 1;
    }
    if view.blocked.is_none() {
        if declared == 0 {
            view.blocked = Some(RustBlocked::NoFields);
        } else if view.sends.is_empty() && view.reads.is_empty() {
            // Every field is skipped: comparing empty sets would read as a pass.
            view.blocked = Some(RustBlocked::NoWireNames);
        }
    }
    Some(view)
}

/// The first line at or after `header` that opens the struct body, if the
/// declaration ends in `;` first it is a tuple or unit struct.
fn struct_body_start(lines: &[&str], header: usize) -> Option<usize> {
    for (index, line) in lines.iter().enumerate().skip(header) {
        let opens_body = match (line.find('{'), line.find(';')) {
            (Some(_), None) => true,
            (None, Some(_)) => return None,
            (Some(brace), Some(semi)) if brace < semi => true,
            (Some(_), Some(_)) => return None,
            (None, None) => false,
        };
        if opens_body {
            return Some(index);
        }
    }
    None
}

/// `pub` / `pub(crate)` / `pub(super)` / `pub(in path)` are all one prefix.
fn strip_visibility(text: &str) -> &str {
    let Some(after) = text.strip_prefix("pub") else {
        return text;
    };
    match after.chars().next() {
        Some('(') => after
            .find(')')
            .map_or(text, |end| after[end + 1..].trim_start()),
        Some(ch) if ch.is_whitespace() => after.trim_start(),
        _ => text,
    }
}

/// The declared name of a struct line, at any visibility.
fn struct_name(trimmed: &str) -> Option<&str> {
    let rest = strip_visibility(trimmed).strip_prefix("struct ")?;
    let ident = ident_before_brace(rest.trim());
    (!ident.is_empty()).then_some(ident)
}

/// Split a field declaration into its identifier. Serde puts a private field on
/// the wire, so visibility never decides what a struct sends.
fn split_field(line: &str) -> Option<String> {
    let trimmed = strip_visibility(line.trim());
    if trimmed.is_empty()
        || trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.starts_with('{')
        || trimmed.starts_with('}')
    {
        return None;
    }
    let colon = trimmed.find(':')?;
    let raw_name = trimmed[..colon].trim();
    let name = raw_name.strip_prefix("r#").unwrap_or(raw_name);
    if !is_ident(name) {
        return None;
    }
    Some(name.to_string())
}

fn is_ident(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|ch| ch.is_alphanumeric() || ch == '_')
}

fn field_wire_name(attrs: &[String], rename_all: &Option<String>, ident: &str) -> String {
    if let Some(rename) = attrs.iter().find_map(|a| serde_attr_value(a, "rename")) {
        return rename;
    }
    match rename_all {
        Some(rule) => apply_rename_all(rule, ident),
        None => ident.to_string(),
    }
}

fn serde_attr_value(attr: &str, key: &str) -> Option<String> {
    let inside = serde_inside(attr).ok()?;
    for part in split_top_commas(inside) {
        let part = part.trim();
        if let Some(eq) = part.find('=')
            && part[..eq].trim() == key
        {
            let rest = part[eq + 1..].trim();
            let q1 = rest.find('"')?;
            let q2 = rest.rfind('"')?;
            return Some(rest[q1 + 1..q2].to_string());
        }
    }
    None
}

fn serde_flag(attr: &str, flag: &str) -> bool {
    let Ok(inside) = serde_inside(attr) else {
        return false;
    };
    split_top_commas(inside).iter().any(|p| p.trim() == flag)
}

fn serde_inside(attr: &str) -> Result<&str, ()> {
    let inside = attr.strip_prefix("#[serde(").ok_or(())?;
    let inside = inside.strip_suffix(']').ok_or(())?;
    Ok(inside.strip_suffix(')').unwrap_or(inside))
}

fn split_top_commas(input: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (index, ch) in input.bytes().enumerate() {
        match ch {
            b'(' | b'<' | b'[' => depth += 1,
            b')' | b'>' | b']' => depth -= 1,
            b',' if depth == 0 => {
                out.push(&input[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    out.push(&input[start..]);
    out
}

fn apply_rename_all(rule: &str, ident: &str) -> String {
    let words: Vec<&str> = ident.split('_').filter(|w| !w.is_empty()).collect();
    match rule {
        "camelCase" => match words.split_first() {
            Some((first, rest)) => {
                let mut out = first.to_lowercase();
                for word in rest {
                    out.push_str(&capitalize(word));
                }
                out
            }
            None => String::new(),
        },
        "PascalCase" => words.iter().map(|w| capitalize(w)).collect(),
        "snake_case" => words.join("_").to_lowercase(),
        "kebab-case" => words.join("-").to_lowercase(),
        "SCREAMING_SNAKE_CASE" => words.join("_").to_uppercase(),
        "lowercase" => ident.to_lowercase(),
        "UPPERCASE" => ident.to_uppercase(),
        _ => ident.to_string(),
    }
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

// ---- TypeScript source ------------------------------------------------------

/// Extract the wire properties of `type_name` from one TS source body.
fn ts_view(body: &str, type_name: &str) -> Option<TsView> {
    ts_view_inner(body, type_name, &mut BTreeSet::new())
}

fn ts_view_inner(body: &str, type_name: &str, seen: &mut BTreeSet<String>) -> Option<TsView> {
    if !seen.insert(type_name.to_string()) {
        return None;
    }
    let lines: Vec<&str> = body.split('\n').collect();
    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        let (decl, extends) = if let Some(rest) = trimmed.strip_prefix("export interface ") {
            split_extends(rest)
        } else if let Some(rest) = trimmed.strip_prefix("export type ") {
            let (name, _) = split_extends(rest);
            (name, None)
        } else {
            i += 1;
            continue;
        };
        if decl != type_name {
            i += 1;
            continue;
        }
        let open_line = count_lines_before(&lines, i) + 1;
        let mut fields = BTreeSet::new();
        let mut depth = 0;
        let mut started = false;
        let mut j = i;
        while j < lines.len() {
            let line = lines[j];
            depth += line.matches('{').count();
            depth -= line.matches('}').count();
            if line.contains('{') {
                started = true;
            }
            if started && let Some(key) = ts_property_key(line) {
                fields.insert(key);
            }
            if started && depth == 0 {
                break;
            }
            j += 1;
        }
        if let Some(parents) = extends {
            for parent in parents {
                if let Some(parent_view) = ts_view_inner(body, &parent, seen) {
                    fields.extend(parent_view.fields);
                }
            }
        }
        return Some(TsView {
            fields,
            line: open_line,
        });
    }
    None
}

fn split_extends(rest: &str) -> (&str, Option<Vec<String>>) {
    let before_brace = rest.split('{').next().unwrap_or(rest).trim();
    let mut parts = before_brace.splitn(2, " extends ");
    let name = parts.next().unwrap_or("").trim();
    let parents = parts.next().map(|after| {
        after
            .split(',')
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect()
    });
    (name, parents)
}

fn ts_property_key(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with("/*") {
        return None;
    }
    let body = trimmed.strip_prefix("readonly ").unwrap_or(trimmed);
    let before_colon = body.split(':').next()?;
    let candidate = before_colon.trim().trim_end_matches('?').trim();
    if candidate.is_empty() {
        return None;
    }
    let key = candidate
        .trim_matches('"')
        .trim_matches('\'')
        .trim_matches('`');
    if !key.is_empty()
        && key
            .chars()
            .all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '-')
    {
        Some(key.to_string())
    } else {
        None
    }
}

fn count_lines_before(lines: &[&str], index: usize) -> usize {
    lines[..index]
        .iter()
        .map(|l| l.chars().filter(|c| *c == '\n').count() + 1)
        .sum()
}

// ---- Comparison --------------------------------------------------------------

/// One declared pair that resolved to a Rust struct on one side.
pub struct PairView<'a> {
    pub go_file: &'a str,
    pub go_type: &'a str,
    pub ts_file: &'a str,
    pub ts_type: &'a str,
    pub rust_file: &'a str,
    pub rust_type: &'a str,
    /// Declared subset: when set, only these names are compared both ways.
    pub fields: Option<&'a [&'static str]>,
}

/// The table row a pair was built from, so its surface claim is judged with its
/// shapes. A pair no row carries is a scanner fixture with no surface to claim.
fn row_for(pair: &PairView) -> Option<&'static wireparity_table::ReadyPair> {
    wireparity_table::READY.iter().find(|row| {
        row.go_file == pair.go_file
            && row.go_type == pair.go_type
            && row.ts_file == pair.ts_file
            && row.ts_type == pair.ts_type
            && row.rust_file == pair.rust_file
            && row.rust_type == pair.rust_type
    })
}

/// Run both directions for one resolved pair.
pub fn compare_pair(root: &Path, pair: &PairView) -> Vec<Finding> {
    let mut out = Vec::new();
    if let Some(row) = row_for(pair) {
        out.extend(surface_findings(root, pair, &row.emitter));
    }
    let rust_source = match fs::read_to_string(root.join(pair.rust_file)) {
        Ok(source) => source,
        Err(_) => {
            out.push(Finding {
                file: pair.rust_file.to_string(),
                line: 1,
                rule: RULE,
                message: format!(
                    "{} is declared a mirrored wire type and is not a Rust struct here",
                    pair.rust_type
                ),
                weight: 1,
            });
            return out;
        }
    };
    let rust = match rust_view(&rust_source, pair.rust_type) {
        Some(view) => view,
        None => {
            out.push(Finding {
                file: pair.rust_file.to_string(),
                line: 1,
                rule: RULE,
                message: format!(
                    "{} is declared a mirrored wire type and is not a Rust struct here",
                    pair.rust_type
                ),
                weight: 1,
            });
            return out;
        }
    };

    if let Some(blocked) = &rust.blocked {
        out.push(Finding {
            file: pair.rust_file.to_string(),
            line: rust.line.max(1),
            rule: RULE,
            message: blocked_message(pair.rust_type, blocked),
            weight: 1,
        });
        return out;
    }

    let ts_body = match fs::read_to_string(root.join(pair.ts_file)) {
        Ok(body) => body,
        Err(_) => {
            out.push(Finding {
                file: pair.ts_file.to_string(),
                line: 1,
                rule: RULE,
                message: format!(
                    "{} mirrors {}.{} and is not declared here",
                    pair.ts_type, pair.go_file, pair.go_type
                ),
                weight: 1,
            });
            return out;
        }
    };
    let ts = match ts_view(&ts_body, pair.ts_type) {
        Some(view) => view,
        None => {
            out.push(Finding {
                file: pair.ts_file.to_string(),
                line: 1,
                rule: RULE,
                message: format!(
                    "{} mirrors {}.{} and is not declared here",
                    pair.ts_type, pair.go_file, pair.go_type
                ),
                weight: 1,
            });
            return out;
        }
    };

    match pair.fields {
        Some(declared) => {
            for name in declared {
                if !rust.sends.contains(*name) {
                    out.push(Finding {
                        file: pair.rust_file.to_string(),
                        line: 1,
                        rule: RULE,
                        message: format!(
                            "{} no longer sends {:?}, a field {} decides from",
                            pair.rust_type, name, pair.ts_type
                        ),
                        weight: 1,
                    });
                }
                if !ts.fields.contains(*name) {
                    out.push(Finding {
                        file: pair.ts_file.to_string(),
                        line: ts.line,
                        rule: RULE,
                        message: format!(
                            "{} no longer declares {:?}, which {}.{} sends and this copy decides from",
                            pair.ts_type, name, pair.go_file, pair.go_type
                        ),
                        weight: 1,
                    });
                }
            }
            for name in ts.fields.iter() {
                if !rust.reads.contains(name) && !declared.contains(&name.as_str()) {
                    out.push(Finding {
                        file: pair.ts_file.to_string(),
                        line: ts.line,
                        rule: RULE,
                        message: format!(
                            "{} reads {:?} and {}.{} never sends it",
                            pair.ts_type, name, pair.go_file, pair.go_type
                        ),
                        weight: 1,
                    });
                }
            }
        }
        None => {
            for name in rust.sends.iter() {
                if !ts.fields.contains(name) {
                    out.push(Finding {
                        file: pair.ts_file.to_string(),
                        line: ts.line,
                        rule: RULE,
                        message: format!(
                            "{} sends {:?} and {} cannot read it",
                            pair.rust_type, name, pair.ts_type
                        ),
                        weight: 1,
                    });
                }
            }
            for name in ts.fields.iter() {
                if !rust.reads.contains(name) {
                    out.push(Finding {
                        file: pair.ts_file.to_string(),
                        line: ts.line,
                        rule: RULE,
                        message: format!(
                            "{} reads {:?} and {} never sends it",
                            pair.ts_type, name, pair.rust_type
                        ),
                        weight: 1,
                    });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_and_skip_are_honoured_on_the_rust_side() {
        let source = r#"
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Node {
    #[serde(rename = "id")]
    pub identifier: String,
    pub parent_id: String,
    #[serde(skip)]
    pub internal: String,
    #[serde(skip_serializing)]
    pub read_only: String,
    #[serde(skip_deserializing)]
    pub write_only: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maybe: Option<String>,
    hidden_field: String,
    pub(crate) crate_field: String,
}
"#;
        let view = rust_view(source, "Node").expect("Node resolves");
        assert_eq!(view.blocked, None);
        assert!(view.sends.contains("id"));
        assert!(view.reads.contains("id"));
        assert!(view.sends.contains("parentId"));
        assert!(!view.sends.contains("internal"));
        assert!(!view.reads.contains("internal"));
        // skip_serializing: readable by Rust, not on the wire.
        assert!(!view.sends.contains("readOnly"));
        assert!(view.reads.contains("readOnly"));
        // skip_deserializing: sent by Rust, not accepted on the way in.
        assert!(view.sends.contains("writeOnly"));
        assert!(!view.reads.contains("writeOnly"));
        // skip_serializing_if: the name is on the wire whenever it is set.
        assert!(view.sends.contains("maybe"));
        assert!(view.reads.contains("maybe"));
        // A private field is still serialized; visibility is not a wire boundary.
        assert!(view.sends.contains("hiddenField"));
        assert!(view.sends.contains("crateField"));
    }

    #[test]
    fn a_private_field_struct_derives_its_wire_names() {
        let source = r#"
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HubBody {
    current: String,
    stale_pin: bool,
    published_at: String,
    has_notes: bool,
}
"#;
        let view = rust_view(source, "HubBody").expect("HubBody resolves");
        assert_eq!(
            view.sends,
            ["current", "stalePin", "publishedAt", "hasNotes"]
                .iter()
                .map(|s| s.to_string())
                .collect()
        );
    }

    #[test]
    fn flattened_and_fieldless_bodies_are_blocked_not_empty() {
        let flattened = r#"
#[serde(rename_all = "camelCase")]
pub struct PackView {
    #[serde(flatten)]
    pack: Pack,
    active: bool,
}
"#;
        let view = rust_view(flattened, "PackView").expect("PackView resolves");
        assert_eq!(view.blocked, Some(RustBlocked::Flatten("pack".into())));
        assert!(!view.sends.contains("pack"));
        assert_eq!(view.line, 3);

        let tuple = "pub struct Wrapper(pub u8);\n";
        let view = rust_view(tuple, "Wrapper").expect("Wrapper resolves");
        assert_eq!(view.blocked, Some(RustBlocked::NoFields));
        assert!(view.sends.is_empty());

        let skipped = r#"
pub struct Ghost {
    #[serde(skip)]
    hidden: String,
}
"#;
        let view = rust_view(skipped, "Ghost").expect("Ghost resolves");
        assert_eq!(view.blocked, Some(RustBlocked::NoWireNames));
    }

    #[test]
    fn lowercase_and_snake_rename_all_apply() {
        let source = r#"
#[serde(rename_all = "snake_case")]
pub struct A {
    pub field_name: String,
}
#[serde(rename_all = "lowercase")]
struct B {
    field_name: String,
}
#[serde(rename_all = "PascalCase")]
pub struct C {
    field_name: String,
}
"#;
        assert!(rust_view(source, "A").unwrap().sends.contains("field_name"));
        // serde's lowercase rule lowers the name and keeps its separators.
        assert!(rust_view(source, "B").unwrap().sends.contains("field_name"));
        assert!(rust_view(source, "C").unwrap().sends.contains("FieldName"));
    }

    #[test]
    fn ts_properties_honour_optional_readonly_and_quoted_keys() {
        let body = r#"
export interface GraphNode {
  id: string;
  parentId?: string;
  readonly wait: string;
  "quoted-key": number;
}
"#;
        let view = ts_view(body, "GraphNode").expect("GraphNode resolves");
        assert_eq!(
            view.fields,
            ["id", "parentId", "wait", "quoted-key"]
                .iter()
                .map(|s| s.to_string())
                .collect()
        );
    }

    #[test]
    fn an_extended_interface_contributes_its_fields() {
        let body = r#"
export interface Base {
  mode: string;
}
export interface Outer extends Base {
  path: string;
}
"#;
        let view = ts_view(body, "Outer").expect("Outer resolves");
        assert!(view.fields.contains("mode"));
        assert!(view.fields.contains("path"));
    }

    // ---- fixture-tree acceptance tests ------------------------------------

    use std::fs;
    use std::path::PathBuf;

    fn fixture_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xtask-wireparity-{tag}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(root: &Path, rel: &str, content: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn pair_for<'a>(
        rust_file: &'a str,
        rust_type: &'a str,
        ts_file: &'a str,
        ts_type: &'a str,
    ) -> PairView<'a> {
        PairView {
            go_file: "g.go",
            go_type: rust_type,
            ts_file,
            ts_type,
            rust_file,
            rust_type,
            fields: None,
        }
    }

    #[test]
    fn both_directions_report_findings() {
        let root = fixture_root("both");
        write(
            &root,
            "rust/model.rs",
            "pub struct Model {\n    pub id: String,\n    pub extra: String,\n}\n",
        );
        write(
            &root,
            "ts/model.ts",
            "export interface Model {\n  id: string;\n  missing: string;\n}\n",
        );
        let pair = pair_for("rust/model.rs", "Model", "ts/model.ts", "Model");
        let findings = compare_pair(&root, &pair);
        assert!(
            findings
                .iter()
                .any(|f| f.message.contains("\"extra\"") && f.message.contains("cannot read"))
        );
        assert!(
            findings
                .iter()
                .any(|f| f.message.contains("\"missing\"") && f.message.contains("never sends"))
        );
    }

    #[test]
    fn skip_serializing_field_is_not_reads_but_unsent() {
        let root = fixture_root("skip");
        write(
            &root,
            "rust/model.rs",
            "#[serde(rename_all = \"camelCase\")]\npub struct Model {\n    #[serde(skip_serializing)]\n    pub readable_only: String,\n    #[serde(skip_deserializing)]\n    pub send_only: String,\n}\n",
        );
        write(
            &root,
            "ts/model.ts",
            "export interface Model {\n  readableOnly: string;\n}\n",
        );
        let pair = pair_for("rust/model.rs", "Model", "ts/model.ts", "Model");
        let findings = compare_pair(&root, &pair);
        // skip_serializing: Rust reads it; the mirror declaring it is not a defect.
        assert!(!findings.iter().any(|f| f.message.contains("readableOnly")));
        // skip_deserializing: Rust sends it; the mirror cannot read it, reported one-way.
        assert!(
            findings
                .iter()
                .any(|f| f.message.contains("sendOnly") && f.message.contains("cannot read"))
        );
    }

    #[test]
    fn rename_and_rename_all_resolve() {
        let root = fixture_root("rename");
        write(
            &root,
            "rust/model.rs",
            "#[serde(rename_all = \"camelCase\")]\npub struct Model {\n    pub user_id: String,\n    #[serde(rename = \"fullName\")]\n    pub full_name: String,\n}\n",
        );
        write(
            &root,
            "ts/model.ts",
            "export interface Model {\n  userId: string;\n  fullName: string;\n}\n",
        );
        let pair = pair_for("rust/model.rs", "Model", "ts/model.ts", "Model");
        assert!(compare_pair(&root, &pair).is_empty());
    }

    /// The Studio hub's shipped shape: every field private, so the old
    /// extraction saw nothing and reported the mirror's own names as phantoms.
    #[test]
    fn the_historical_casing_mismatch_is_caught_both_ways() {
        let root = fixture_root("casing");
        write(
            &root,
            "rust/hub.rs",
            "#[derive(Serialize)]\npub struct VersionHubBody {\n    current: String,\n    stale_pin: bool,\n    published_at: String,\n    has_notes: bool,\n}\n",
        );
        write(
            &root,
            "ts/hub.ts",
            "export interface VersionHub {\n  current: string;\n  stalePin: boolean;\n  publishedAt: string;\n  hasNotes: boolean;\n}\n",
        );
        let pair = pair_for("rust/hub.rs", "VersionHubBody", "ts/hub.ts", "VersionHub");
        let findings = compare_pair(&root, &pair);
        for name in ["stale_pin", "published_at", "has_notes"] {
            assert!(
                findings
                    .iter()
                    .any(|f| f.message.contains(&format!("\"{name}\""))
                        && f.message.contains("cannot read")),
                "{name}: {findings:?}"
            );
        }
        for name in ["stalePin", "publishedAt", "hasNotes"] {
            assert!(
                findings
                    .iter()
                    .any(|f| f.message.contains(&format!("\"{name}\""))
                        && f.message.contains("never sends")),
                "{name}: {findings:?}"
            );
        }
    }

    /// A private field the mirror never declares was the silent case: the public
    /// fields matched, so the pair reported nothing at all.
    #[test]
    fn a_private_unread_field_is_reported_where_public_ones_match() {
        let root = fixture_root("private-silent");
        write(
            &root,
            "rust/hub.rs",
            "#[serde(rename_all = \"camelCase\")]\npub struct HubBody {\n    pub current: String,\n    stale_pin: bool,\n}\n",
        );
        write(
            &root,
            "ts/hub.ts",
            "export interface Hub {\n  current: string;\n}\n",
        );
        let pair = pair_for("rust/hub.rs", "HubBody", "ts/hub.ts", "Hub");
        let findings = compare_pair(&root, &pair);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("\"stalePin\""));
        assert!(findings[0].message.contains("cannot read"));
    }

    #[test]
    fn a_flattened_pair_reports_instead_of_passing() {
        let root = fixture_root("flatten");
        write(
            &root,
            "rust/pack.rs",
            "pub struct PackView {\n    #[serde(flatten)]\n    pack: Pack,\n    active: bool,\n}\n",
        );
        write(
            &root,
            "ts/pack.ts",
            "export interface ThemePack {\n  id: string;\n  active: boolean;\n}\n",
        );
        let pair = pair_for("rust/pack.rs", "PackView", "ts/pack.ts", "ThemePack");
        let findings = compare_pair(&root, &pair);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("cannot be compared"));
        assert!(findings[0].message.contains("\"pack\""));
    }

    #[test]
    fn missing_ts_type_is_a_finding() {
        let root = fixture_root("missing-ts");
        write(
            &root,
            "rust/model.rs",
            "pub struct Model {\n    pub id: String,\n}\n",
        );
        write(
            &root,
            "ts/model.ts",
            "export interface Other {\n  id: string;\n}\n",
        );
        let pair = pair_for("rust/model.rs", "Model", "ts/model.ts", "Model");
        let findings = compare_pair(&root, &pair);
        assert!(
            findings
                .iter()
                .any(|f| f.message.contains("not declared here"))
        );
    }

    #[test]
    fn missing_rust_struct_is_a_finding() {
        let root = fixture_root("missing-rust");
        write(
            &root,
            "ts/model.ts",
            "export interface Model {\n  id: string;\n}\n",
        );
        let pair = pair_for("rust/model.rs", "Model", "ts/model.ts", "Model");
        let findings = compare_pair(&root, &pair);
        assert!(
            findings
                .iter()
                .any(|f| f.message.contains("not a Rust struct here"))
        );
    }

    #[test]
    fn table_rows_carry_reasons_and_targets() {
        for pair in crate::lint::wireparity_table::READY.iter() {
            assert!(!pair.reason.is_empty());
            assert!(!pair.rust_file.is_empty());
            assert!(!pair.ts_file.is_empty());
            assert!(!pair.ts_type.is_empty());
        }
    }

    /// A READY row the scanner reads as an empty body is the silent pass this
    /// gate exists to prevent, so the declared table is walked for real.
    #[test]
    fn every_ready_pair_reads_a_field_set() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("xtask is a workspace member")
            .to_path_buf();
        let mut unread: Vec<String> = Vec::new();
        for pair in crate::lint::wireparity_table::READY.iter() {
            let reason = match fs::read_to_string(root.join(pair.rust_file))
                .ok()
                .and_then(|source| rust_view(&source, pair.rust_type))
            {
                None => format!("{} is not a readable struct", pair.rust_type),
                Some(view) => match &view.blocked {
                    Some(blocked) => blocked_message(pair.rust_type, blocked),
                    None if view.sends.is_empty() && view.reads.is_empty() => {
                        format!("{} sends and reads no field name", pair.rust_type)
                    }
                    None => continue,
                },
            };
            unread.push(format!("{}: {reason}", pair.rust_file));
        }
        assert!(
            unread.is_empty(),
            "uncompared READY pairs:\n{}",
            unread.join("\n")
        );
    }

    fn root() -> std::path::PathBuf {
        crate::manifest::repo_root()
    }

    #[test]
    fn a_route_outside_the_mounted_inventory_is_a_gap() {
        let gap = surface_gap(
            &root(),
            &Emitter::Route("/history/nothing"),
            "HistoryToolCall",
        );
        assert_eq!(gap, Some(SurfaceGap::Unmounted("/history/nothing")));
    }

    /// The claim resolves through the same walk `cargo xtask ports` reads, so the
    /// two gates cannot disagree about what the composition root mounts.
    #[test]
    fn a_mounted_route_carries_its_row() {
        assert_eq!(
            surface_gap(
                &root(),
                &Emitter::Route("/history/tool/{call}"),
                "ToolOutputPage"
            ),
            None
        );
    }

    #[test]
    fn a_frame_kind_the_kernel_never_declares_is_a_gap() {
        let gap = surface_gap(&root(), &Emitter::Frame("turn_finished"), "Tool");
        assert_eq!(gap, Some(SurfaceGap::UnknownKind("turn_finished")));
    }

    #[test]
    fn a_declared_frame_kind_carries_its_row() {
        assert_eq!(
            surface_gap(&root(), &Emitter::Frame("tool_result"), "Tool"),
            None
        );
    }

    /// A kind the taxonomy carries and no producer module names is describable but
    /// unsent: the difference between a wire and a fixture.
    #[test]
    fn a_taxonomy_kind_no_producer_names_is_a_gap() {
        let gap = surface_gap(&root(), &Emitter::Frame("graph_delta"), "Delta");
        assert_eq!(gap, Some(SurfaceGap::Unproduced("graph_delta")));
    }

    #[test]
    fn a_site_that_never_shapes_the_type_is_a_gap() {
        let gap = surface_gap(
            &root(),
            &Emitter::Card {
                frame: "tool_result",
                site: KIND_FILE,
            },
            "NothingBuiltHere",
        );
        assert_eq!(
            gap,
            Some(SurfaceGap::NoShapeAtSite {
                site: KIND_FILE,
                type_name: "NothingBuiltHere".to_string(),
            })
        );
    }

    /// An unreadable authority is reported as unproven, never as a satisfied claim:
    /// a gate that goes quiet when it cannot read is a gate that passes anything.
    #[test]
    fn an_unreadable_authority_stays_unproven() {
        let gap = surface_gap(
            &root(),
            &Emitter::Card {
                frame: "tool_result",
                site: "Core/crates/contract/src/nowhere.rs",
            },
            "Tool",
        );
        assert_eq!(
            gap,
            Some(SurfaceGap::AuthorityUnavailable(
                "Core/crates/contract/src/nowhere.rs"
            ))
        );
    }

    #[test]
    fn shaping_a_type_is_reading_it_as_a_value() {
        let source = r#"
pub struct Spec {
    pub body: Vec<Node>,
}
impl Spec {
    fn one() -> Spec {
        Spec { body: Vec::new() }
    }
}
fn keep(spec: &Spec) -> Result<Spec, String> { Ok(Spec::default()) }
use crate::other::Spec;
// Spec appears in prose only.
"#;
        assert!(shapes_type(source, "Spec"));
        assert!(!shapes_type("pub struct Spec {\n}", "Spec"));
        assert!(!shapes_type("pub enum Spec {}\nimpl Spec {}", "Spec"));
        assert!(!shapes_type("use crate::other::Spec;\n", "Spec"));
        assert!(!shapes_type(
            "// Spec never appears outside prose.\n",
            "Spec"
        ));
    }

    /// The name table is read from its declaration: a doc link earlier in the file
    /// must not become the group the taxonomy is taken from.
    #[test]
    fn the_group_read_is_the_declaration_not_the_first_mention() {
        let source = "/// See [`NAMES`] for the table.\npub const NAMES: [&str; 2] = [\n\"a\",\n\"b\",\n];\n";
        let group = declared_group(source, "NAMES").expect("the const group resolves");
        assert_eq!(string_literals(&source[group.0..group.1]), ["a", "b"]);
    }

    #[test]
    fn every_ready_row_names_a_live_surface() {
        let unproven: Vec<String> = wireparity_table::READY
            .iter()
            .filter_map(|row| {
                surface_gap(&root(), &row.emitter, row.rust_type)
                    .map(|gap| format!("{}:{} → {gap:?}", row.rust_file, row.rust_type))
            })
            .collect();
        assert!(
            unproven.is_empty(),
            "READY rows with no mounted emitter:\n{}",
            unproven.join("\n")
        );
    }
}
