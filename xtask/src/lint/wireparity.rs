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

/// The modules that write frame kinds, each naming them in a `pub const`. That name
/// is the handle the gate follows: a declared kind no code builds is a frame this
/// tree can describe and never send.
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

/// Why a surface claim does not hold: absences a reader must not have to tell
/// apart from one another by their sentences.
#[derive(Debug, PartialEq, Eq)]
pub enum SurfaceGap {
    /// The pattern is not in the mounted inventory.
    Unmounted(&'static str),
    /// The kind is not one the kernel declares it emits.
    UnknownKind(&'static str),
    /// The kind is in the taxonomy and no producer module names it.
    Unproduced(&'static str),
    /// A producer declares the kind and no code builds a frame from it, so the
    /// row's surface is a constant with no send behind it.
    KindNeverBuilt {
        kind: &'static str,
        declared_at: String,
    },
    /// A frame of the kind is built, and nowhere it is built does the row's type
    /// appear as data, so the kind carries these bytes on paper only.
    KindShapeUnproven {
        kind: &'static str,
        site: String,
        type_name: String,
    },
    /// The named site never shapes the row's type.
    NoShapeAtSite {
        site: &'static str,
        type_name: String,
    },
    /// The pattern is mounted and no arm behind it hands a value to an encoder.
    RouteRefuses { handler: String },
    /// The only payload an arm encodes is a `json!` literal, so no Rust type owns
    /// the field set the row declares.
    HandBuiltBody { handler: String, type_name: String },
    /// An arm encodes a value, and nowhere the handler lives does that value carry
    /// the row's type, so the tie between the route and the pair is unproven.
    RouteShapeUnproven { handler: String, type_name: String },
    /// Nothing in the host registers this pattern with a handler this tree defines.
    NoRouteHandler(&'static str),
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

/// One `pub const …: &str = "…"` line in a producer module: the wire value it
/// declares, the name a construction has to reference, and where it sits.
struct KindWrite {
    file: &'static str,
    name: String,
    line: usize,
}

/// The frame kinds each producer module declares, keyed by wire value. The name is
/// what an emitter must use, so a declaration can be told from a send.
fn declared_writes(root: &Path) -> Result<BTreeMap<String, Vec<KindWrite>>, ()> {
    let mut out: BTreeMap<String, Vec<KindWrite>> = BTreeMap::new();
    for file in KIND_WRITERS {
        let source = fs::read_to_string(root.join(file)).map_err(|_| ())?;
        for (index, line) in source.lines().enumerate() {
            let Some(rest) = line.trim_start().strip_prefix("pub const") else {
                continue;
            };
            let Some((head, value)) = rest.split_once("= \"") else {
                continue;
            };
            let Some(end) = value.find('"') else { continue };
            let name = head.split(':').next().unwrap_or("").trim();
            if !is_ident(name) {
                continue;
            }
            out.entry(value[..end].to_string())
                .or_default()
                .push(KindWrite {
                    file,
                    name: name.to_string(),
                    line: index + 1,
                });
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

/// The sources the kernel's route table is written in — the tree `cargo xtask
/// ports` walks, so a row cannot claim a handler the host never compiles.
const HOST_SRC: &str = "Core/crates/serve/src";
const ROUTE_CALL: &str = ".route(";
/// The routing helpers that bind a handler to the pattern. `fallback` stays out:
/// it answers the verbs the row does not claim.
const SERVICES: [&str; 6] = ["get", "post", "put", "patch", "delete", "any"];
/// The calls that hand a value to the JSON encoder.
const WRITERS: [&str; 6] = [
    "write_json(",
    "write_json_at(",
    "write_json_cached(",
    "serde_json::to_vec",
    "serde_json::to_value",
    "serde_json::to_string",
];
/// A payload spelled out at the call site instead of declared as a Rust type.
const JSON_LITERAL: &str = "json!(";
/// The calls that put bytes into a declared type. A route that decodes a body
/// carries the row's fields inbound, never outbound.
const READERS: [&str; 4] = [
    "decode_body::<",
    "serde_json::from_slice::<",
    "serde_json::from_str::<",
    "serde_json::from_value::<",
];
/// Rows whose carriage the arm cannot prove: recorded debt, one per line, an array
/// that only shrinks. A frame row spells its surface `/frame/<kind>`.
pub const CARRIAGE_TABLE: &str = "xtask/wireparity-carriage-baseline.json";
/// The namespace a frame row's carriage debt is keyed under: a frame kind is no
/// path the router mounts, so it cannot collide with a route pattern.
const FRAME_SURFACE: &str = "/frame/";

/// What a mounted arm does where its pattern answers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Carriage {
    /// No value reaches an encoder: the arm can only refuse or answer a status.
    Silent,
    /// Only a `json!` literal reaches one, so no Rust type owns the field set.
    HandBuilt,
    /// A value reaches one.
    Writes,
}

/// Comments blanked, strings and their offsets kept, so a pattern in prose is not
/// read as a registration and one inside a `r#"…"#` is not lost with the code
/// around it.
fn code_text(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if let Some(stop) = comment_end(bytes, index) {
            for byte in &bytes[index..stop] {
                out.push(if *byte == b'\n' { b'\n' } else { b' ' });
            }
            index = stop;
            continue;
        }
        if let Some(stop) = literal_end(bytes, index) {
            out.extend_from_slice(&bytes[index..stop]);
            index = stop;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The offset past the comment at `start`, which is the whole line for `//` and
/// the group for `/*`, nesting counted the way the language counts it.
fn comment_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes[start..].starts_with(b"//") {
        let mut at = start + 2;
        while at < bytes.len() && bytes[at] != b'\n' {
            at += 1;
        }
        return Some(at);
    }
    if !bytes[start..].starts_with(b"/*") {
        return None;
    }
    let mut at = start + 2;
    let mut depth = 1;
    while at < bytes.len() {
        if bytes[at..].starts_with(b"*/") {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return Some(at);
            }
            continue;
        }
        if bytes[at..].starts_with(b"/*") {
            depth += 1;
            at += 2;
            continue;
        }
        at += 1;
    }
    Some(bytes.len())
}

/// The offset past the literal starting at `start`, when a literal starts there.
/// A lifetime spells the same opening quote and closes nothing, so `&'a str`
/// stays visible while a char, a byte string, and a `r#"…"#` are stepped whole.
fn literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    match bytes[start] {
        b'"' => plain_literal(bytes, start),
        b'\'' => char_literal(bytes, start),
        b'r' => raw_literal(bytes, start + 1),
        b'b' => {
            let after = start + 1;
            if bytes.get(after) == Some(&b'"') {
                plain_literal(bytes, after)
            } else if matches!(bytes.get(after), Some(&b'r')) {
                raw_literal(bytes, after + 1)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// The offset past a raw string, given the offset of its first `#` or `"`.
fn raw_literal(bytes: &[u8], at: usize) -> Option<usize> {
    let mut hashes = 0;
    while bytes.get(at + hashes) == Some(&b'#') {
        hashes += 1;
    }
    if bytes.get(at + hashes) != Some(&b'"') {
        return None;
    }
    let mut index = at + hashes + 1;
    while index < bytes.len() {
        if bytes[index] == b'"' {
            let mut trail = 0;
            while trail < hashes && bytes.get(index + 1 + trail) == Some(&b'#') {
                trail += 1;
            }
            if trail == hashes {
                return Some(index + 1 + trail);
            }
        }
        index += 1;
    }
    Some(bytes.len())
}

/// The offset past a `"`-delimited string whose opening quote is at `open`.
fn plain_literal(bytes: &[u8], open: usize) -> Option<usize> {
    let mut at = open + 1;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'"' => return Some(at + 1),
            _ => at += 1,
        }
    }
    Some(at)
}

/// The offset past a `'`-delimited character literal, or `None` when the quote
/// opens a lifetime.
fn char_literal(bytes: &[u8], open: usize) -> Option<usize> {
    let mut at = open + 1;
    if bytes.get(at) == Some(&b'\\') {
        at += 2;
    } else {
        at += 1;
    }
    if bytes.get(at) == Some(&b'\'') {
        return Some(at + 1);
    }
    None
}

/// The serve sources, comment-blanked and cached: the carriage walk asks once per
/// row and each read opens every handler in the host.
fn serve_sources(root: &Path) -> Result<Vec<(String, String)>, ()> {
    static CACHE: Mutex<BTreeMap<String, Vec<(String, String)>>> = Mutex::new(BTreeMap::new());
    let key = root.display().to_string();
    if let Some(guard) = locked(&CACHE)
        && let Some(found) = guard.get(&key)
    {
        return Ok(found.clone());
    }
    let mut out = Vec::new();
    let mut stack = vec![root.join(HOST_SRC)];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.ends_with(".rs") || name.ends_with("_tests.rs") || name.ends_with("_test.rs") {
                continue;
            }
            let Ok(body) = fs::read_to_string(&path) else {
                continue;
            };
            let rel = path
                .strip_prefix(root)
                .unwrap_or(path.as_path())
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, code_text(&body.replace("\r\n", "\n"))));
        }
    }
    if out.is_empty() {
        return Err(());
    }
    out.sort();
    locked(&CACHE).ok_or(())?.insert(key, out.clone());
    Ok(out)
}

/// One `.route("…", get(h).post(h))` arm that contributes a mounted pattern.
struct Registration {
    file: String,
    handlers: Vec<String>,
}

fn registrations(root: &Path, pattern: &str) -> Result<Vec<Registration>, ()> {
    let want = crate::ports::canonical(pattern);
    let mut out = Vec::new();
    for (file, source) in serve_sources(root)? {
        for open in route_calls(&source) {
            let Some(args) = paren_span(&source, open) else {
                continue;
            };
            let Some(literal) = first_string(&source[args.0..args.1]) else {
                continue;
            };
            if crate::ports::canonical(&literal) != want {
                continue;
            }
            let handlers = verb_handlers(&source[args.0..args.1]);
            if !handlers.is_empty() {
                out.push(Registration {
                    file: file.clone(),
                    handlers,
                });
            }
        }
    }
    Ok(out)
}

/// The `(` of every `.route(` call, with literals stepped over so a pattern
/// spelled inside a string registers nothing.
fn route_calls(source: &str) -> Vec<usize> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if let Some(stop) = literal_end(bytes, index) {
            index = stop;
            continue;
        }
        if bytes[index..].starts_with(ROUTE_CALL.as_bytes()) {
            out.push(index + ROUTE_CALL.len() - 1);
            index += ROUTE_CALL.len();
            continue;
        }
        index += 1;
    }
    out
}

/// An identifier character before an offset makes `.route(` part of a longer word.
fn word_before(source: &str, at: usize) -> bool {
    let before = source[..at].chars().next_back();
    before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.')
}

/// The contents of the `(` opened at `open`, as a byte range. Literals are
/// stepped whole, so a `)` written as `')'` cannot close a call.
fn paren_span(source: &str, open: usize) -> Option<(usize, usize)> {
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut index = open;
    while index < bytes.len() {
        if let Some(stop) = literal_end(bytes, index) {
            index = stop;
            continue;
        }
        match bytes[index] {
            b'(' => depth += 1,
            b')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some((open + 1, index));
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// The first double-quoted literal in a span.
fn first_string(span: &str) -> Option<String> {
    let open = span.find('"')?;
    let rest = &span[open + 1..];
    let close = rest.find('"')?;
    Some(rest[..close].to_string())
}

/// The handlers a service expression binds, ignoring the `fallback` arm, which
/// answers a verb the row does not claim.
fn verb_handlers(service: &str) -> Vec<String> {
    let mut out = Vec::new();
    for verb in SERVICES {
        let needle = format!("{verb}(");
        let mut from = 0;
        while let Some(found) = service[from..].find(&needle) {
            let at = from + found;
            from = at + needle.len();
            if word_before(service, at) {
                continue;
            }
            let Some(end) = paren_span(service, at + verb.len()) else {
                continue;
            };
            let inner = service[end.0..end.1].trim();
            let head = inner.split(&['(', '.', ' '][..]).next().unwrap_or("");
            if head.split("::").any(is_ident) && head != "method_not_allowed_response" {
                out.push(head.to_string());
            }
        }
    }
    out
}

/// Where a handler path is defined, and its body. A path spells its own module
/// file first, the registering file next, and a bare name that no candidate
/// holds is resolved only when one host file defines it: two spellings leave the
/// site undetermined, and an undetermined site is a finding, not a guess.
fn handler_def(root: &Path, file: &str, handler: &str) -> Option<(String, usize, String)> {
    let sources = serve_sources(root).ok()?;
    let name = handler.rsplit("::").next()?;
    let module = handler.rsplit_once("::").map(|(path, _)| {
        let path = path.strip_prefix("crate::").unwrap_or(path);
        path.replace("::", "/")
    });
    let dir = file
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .unwrap_or(HOST_SRC);
    let mut order = Vec::new();
    if let Some(module) = module {
        order.push(format!("{dir}/{module}.rs"));
        order.push(format!("{dir}/{module}/mod.rs"));
        order.push(format!("{HOST_SRC}/{module}.rs"));
        order.push(format!("{HOST_SRC}/{module}/mod.rs"));
    }
    order.push(file.to_string());
    for guess in &order {
        let Some((site, source)) = sources.iter().find(|(f, _)| f == guess) else {
            continue;
        };
        if let Some((line, body)) = fn_definition(source, name) {
            return Some((site.clone(), line, body));
        }
    }
    let found: Vec<(String, usize, String)> = sources
        .iter()
        .filter_map(|(site, source)| {
            fn_definition(source, name).map(|(line, body)| (site.clone(), line, body))
        })
        .collect();
    if found.len() != 1 {
        return None;
    }
    found.into_iter().next()
}

/// The line and body of `fn name(…)` in a comment-blanked source.
fn fn_definition(source: &str, name: &str) -> Option<(usize, String)> {
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let rest = strip_visibility(trimmed);
        let rest = rest.strip_prefix("async ").unwrap_or(rest);
        let head = format!("fn {name}");
        if rest.starts_with(&head)
            && !rest[head.len()..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            let open = body_open(source, offset)?;
            let close = brace_span(source, open)?;
            return Some((
                source[..offset].lines().count(),
                source[open + 1..close].to_string(),
            ));
        }
        offset += line.len();
    }
    None
}

/// The `{` that opens the body: the first brace outside every parameter list, so
/// a destructuring parameter `Path { id }` is not mistaken for one. A `;` at that
/// level is a trait declaration with no body to read.
fn body_open(source: &str, from: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut depth = 0i32;
    let mut index = from;
    while index < bytes.len() {
        if let Some(stop) = literal_end(bytes, index) {
            index = stop;
            continue;
        }
        match bytes[index] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b';' if depth == 0 => return None,
            b'{' if depth == 0 => return Some(index),
            _ => {}
        }
        index += 1;
    }
    None
}

/// The offset of the `}` closing the `{` opened at `open`.
fn brace_span(source: &str, open: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut index = open;
    while index < bytes.len() {
        if let Some(stop) = literal_end(bytes, index) {
            index = stop;
            continue;
        }
        match bytes[index] {
            b'{' => depth += 1,
            b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// What the handler's arm does with a payload, following one hop into a helper in
/// the same file, which is where this tree puts its encoders.
fn carriage_of(root: &Path, file: &str, body: &str) -> Carriage {
    if let Some(carriage) = carriage_of_body(body) {
        return carriage;
    }
    let mut helpers = BTreeSet::new();
    for (name, _) in called_fns(body) {
        if name == "write_json" || !helpers.insert(name.clone()) {
            continue;
        }
        if let Some((_, _, helper)) = handler_def(root, file, &name)
            && let Some(carriage) = carriage_of_body(&helper)
        {
            return carriage;
        }
    }
    Carriage::Silent
}

/// The types a body decodes a request into, read off the codec's own argument.
fn decoded_types(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for needle in READERS {
        let mut from = 0;
        while let Some(found) = body[from..].find(needle) {
            let at = from + found + needle.len();
            from = at;
            let Some(close) = body[at..].find('>') else {
                continue;
            };
            let name = body[at..at + close].trim();
            if is_ident(name) {
                out.push(name.to_string());
            }
        }
    }
    out
}

/// `None` when the body reaches no encoder at all.
fn carriage_of_body(body: &str) -> Option<Carriage> {
    let mut typed = false;
    let mut literal = false;
    for arg in writer_args(body) {
        if arg.contains(JSON_LITERAL) {
            literal = true;
        } else {
            typed = true;
        }
    }
    if typed {
        return Some(Carriage::Writes);
    }
    literal.then_some(Carriage::HandBuilt)
}

/// The argument expressions handed to each encoder call.
fn writer_args(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for needle in WRITERS {
        let mut from = 0;
        while let Some(found) = body[from..].find(needle) {
            let at = from + found;
            from = at + needle.len();
            let open = if needle.ends_with('(') {
                at + needle.len() - 1
            } else {
                match body[at + needle.len()..].find('(') {
                    Some(paren) => at + needle.len() + paren,
                    None => continue,
                }
            };
            let Some(end) = paren_span(body, open) else {
                continue;
            };
            for part in split_top_commas(&body[end.0..end.1]) {
                let part = part.trim().to_string();
                if !part.is_empty() && !part.starts_with("StatusCode::") {
                    out.push(part);
                }
            }
        }
    }
    out
}

/// Every `name(` call in a body, with the shortest spelling first.
fn called_fns(body: &str) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let bytes = body.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii_alphabetic() && bytes[index] != b'_' {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len()
            && (bytes[index].is_ascii_alphanumeric() || matches!(bytes[index], b'_' | b':'))
        {
            index += 1;
        }
        let word = &body[start..index];
        let call = bytes.get(index) == Some(&b'(');
        let method = body[..start].trim_end().ends_with('.');
        if call && !method && word.len() > 2 && is_ident(word) {
            out.push((word.to_string(), start));
        }
    }
    out
}

/// Whether this source holds the declared type as data, including the constructor
/// path a handler writes through: `write_json(&View::from_model(&m))`.
fn shapes_value(source: &str, type_name: &str) -> bool {
    if shapes_type(source, type_name) {
        return true;
    }
    let head = format!("{type_name}::");
    for line in source.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with('*') {
            continue;
        }
        let mut at = 0;
        while let Some(found) = trimmed[at..].find(&head) {
            let start = at + found;
            at = start + head.len();
            let before = trimmed[..start].chars().next_back();
            let after = trimmed[at..].chars().next();
            let path_word = before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == ':');
            let assoc = after
                .map(|c| c.is_alphanumeric() || c == '_')
                .unwrap_or(false);
            if !path_word && assoc {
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
        Emitter::Route(pattern) => route_gap(root, pattern, type_name),
        Emitter::Frame(kind) => kind_gap(root, kind, Some(type_name)),
        Emitter::Card { frame, site } => {
            // A card's bytes are shaped at `site`, so its kind arm proves only
            // that a frame of the kind is ever built.
            if let Some(gap) = kind_gap(root, frame, None) {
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

/// A mounted pattern is only half of a wire: the arm behind it has to hand the
/// row's type to an encoder, or the row describes bytes nothing sends.
fn route_gap(root: &Path, pattern: &'static str, type_name: &str) -> Option<SurfaceGap> {
    let routes = match mounted_routes(root) {
        Err(()) => return Some(SurfaceGap::AuthorityUnavailable("mounted-route inventory")),
        Ok(routes) => routes,
    };
    if !routes.contains(&crate::ports::canonical(pattern)) {
        return Some(SurfaceGap::Unmounted(pattern));
    }
    let found = match registrations(root, pattern) {
        Err(()) => return Some(SurfaceGap::AuthorityUnavailable("route registrations")),
        Ok(found) => found,
    };
    let mut best: Option<SurfaceGap> = None;
    for reg in &found {
        for name in &reg.handlers {
            let Some((file, line, body)) = handler_def(root, &reg.file, name) else {
                continue;
            };
            let handler = format!("{file}:{line}");
            if decoded_types(&body).iter().any(|name| name == type_name) {
                return None;
            }
            match carriage_of(root, &file, &body) {
                Carriage::Silent => keep(&mut best, SurfaceGap::RouteRefuses { handler }),
                Carriage::HandBuilt => keep(
                    &mut best,
                    SurfaceGap::HandBuiltBody {
                        handler,
                        type_name: type_name.to_string(),
                    },
                ),
                Carriage::Writes => {
                    let shaped = fs::read_to_string(root.join(&file))
                        .ok()
                        .is_some_and(|source| shapes_value(&source, type_name));
                    if shaped {
                        return None;
                    }
                    keep(
                        &mut best,
                        SurfaceGap::RouteShapeUnproven {
                            handler,
                            type_name: type_name.to_string(),
                        },
                    );
                }
            }
        }
    }
    best.or(Some(SurfaceGap::NoRouteHandler(pattern)))
}

/// The first gap the walk found: `Silent` says more than `HandBuilt`, which says
/// more than a type the reader cannot tie to the arm.
fn keep(slot: &mut Option<SurfaceGap>, gap: SurfaceGap) {
    let rank = |gap: &SurfaceGap| match gap {
        SurfaceGap::RouteRefuses { .. } => 3,
        SurfaceGap::HandBuiltBody { .. } => 2,
        _ => 1,
    };
    if slot.as_ref().is_none_or(|held| rank(&gap) > rank(held)) {
        *slot = Some(gap);
    }
}

fn kind_gap(root: &Path, kind: &'static str, type_name: Option<&str>) -> Option<SurfaceGap> {
    match frame_kinds(root) {
        Err(()) => return Some(SurfaceGap::AuthorityUnavailable("frame-kind taxonomy")),
        Ok(kinds) if !kinds.contains(kind) => return Some(SurfaceGap::UnknownKind(kind)),
        Ok(_) => {}
    }
    let writes = match declared_writes(root) {
        Err(()) => return Some(SurfaceGap::AuthorityUnavailable("frame-kind writers")),
        Ok(writes) => writes,
    };
    let declared = match writes.get(kind) {
        Some(declared) => declared,
        None => return Some(SurfaceGap::Unproduced(kind)),
    };
    let mut best: Option<SurfaceGap> = None;
    for write in declared {
        let sources = match producer_sources(root, write.file) {
            Err(()) => {
                return Some(SurfaceGap::AuthorityUnavailable("frame emitter sources"));
            }
            Ok(sources) => sources,
        };
        let built: Vec<(String, usize)> = sources
            .iter()
            .filter_map(|(file, source)| {
                constant_site(source, file == write.file, &write.name, write.line)
                    .map(|line| (file.clone(), line))
            })
            .collect();
        if built.is_empty() {
            continue;
        }
        let type_name = type_name?;
        for (file, _) in &built {
            let carries = sources
                .iter()
                .find(|(name, _)| name == file)
                .is_some_and(|(_, source)| type_is_data(source, type_name));
            if carries {
                return None;
            }
        }
        let (file, line) = &built[0];
        keep(
            &mut best,
            SurfaceGap::KindShapeUnproven {
                kind,
                site: format!("{file}:{line}"),
                type_name: type_name.to_string(),
            },
        );
    }
    best.or_else(|| {
        let first = &declared[0];
        Some(SurfaceGap::KindNeverBuilt {
            kind,
            declared_at: format!("{}:{}", first.file, first.line),
        })
    })
}

/// The sources that may build a frame of a producer's kind: the `src` tree of the
/// crate owning the declaring module, comment-blanked with every `#[cfg(test)]` item
/// removed, because a fixture that sends a frame is not a producer.
fn producer_sources(root: &Path, file: &str) -> Result<Vec<(String, String)>, ()> {
    static CACHE: Mutex<BTreeMap<String, Vec<(String, String)>>> = Mutex::new(BTreeMap::new());
    let head = file
        .split_once("/src/")
        .map(|(head, _)| format!("{head}/src"))
        .ok_or(())?;
    let key = format!("{}|{head}", root.display());
    if let Some(guard) = locked(&CACHE)
        && let Some(found) = guard.get(&key)
    {
        return Ok(found.clone());
    }
    let mut out = Vec::new();
    let mut stack = vec![root.join(&head)];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = match path.file_name().and_then(|n| n.to_str()) {
                Some(name) => name.to_string(),
                None => continue,
            };
            if path.is_dir() {
                if name != "tests" {
                    stack.push(path);
                }
                continue;
            }
            if !name.ends_with(".rs")
                || name == "tests.rs"
                || name.ends_with("_tests.rs")
                || name.ends_with("_test.rs")
            {
                continue;
            }
            let Ok(body) = fs::read_to_string(&path) else {
                continue;
            };
            let rel = path
                .strip_prefix(root)
                .unwrap_or(path.as_path())
                .to_string_lossy()
                .replace('\\', "/");
            let text = without_tests(&code_text(&body.replace("\r\n", "\n")));
            out.push((rel, text));
        }
    }
    if out.is_empty() {
        return Err(());
    }
    out.sort();
    locked(&CACHE).ok_or(())?.insert(key, out.clone());
    Ok(out)
}

/// The first line where a blanked source uses `name` as a value. Another file has to
/// reach it through a path; the declaring file may spell it bare, and its own
/// declaration line and any `use` of it name no frame.
fn constant_site(source: &str, declaring: bool, name: &str, declared_line: usize) -> Option<usize> {
    let mut at = 0;
    while let Some(start) = find_word(source, name, at) {
        at = start + name.len();
        let line = source[..start].lines().count();
        if line == declared_line {
            continue;
        }
        let head = source[..start].rsplit('\n').next().unwrap_or("");
        if strip_visibility(head.trim_start()).starts_with("use ") {
            continue;
        }
        if head.trim_end().ends_with("::") || declaring {
            return Some(line);
        }
    }
    None
}

/// Whether the file that builds the frame also holds the row's type as data: a local
/// literal, a literal written through its module path, or one under the alias the
/// file imported it as, which is how the kernel spells a wire type that collides.
fn type_is_data(source: &str, type_name: &str) -> bool {
    names_type(source, type_name)
        || imported_as(source, type_name)
            .iter()
            .any(|alias| names_type(source, alias))
}

/// `shapes_value` plus the two spellings it reads as a path or a borrow: a literal
/// written through its module path, and a borrowed slice's element type.
fn names_type(source: &str, type_name: &str) -> bool {
    if shapes_value(source, type_name) {
        return true;
    }
    let mut at = 0;
    while let Some(start) = find_word(source, type_name, at) {
        at = start + type_name.len();
        let left = source[..start].trim_end();
        let right = source[at..].trim_start();
        if left.ends_with("::") && right.starts_with('{')
            || left.ends_with("&[") && right.starts_with(']')
        {
            return true;
        }
    }
    false
}

/// The aliases a file imports `type_name` under, read off the `as` clause.
fn imported_as(source: &str, type_name: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in source.lines() {
        let text = strip_visibility(line.trim_start());
        if !text.starts_with("use ") {
            continue;
        }
        let Some(at) = find_word(text, type_name, 0) else {
            continue;
        };
        let Some(rest) = text[at + type_name.len()..].trim_start().strip_prefix("as") else {
            continue;
        };
        let alias: String = rest
            .trim_start()
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if is_ident(&alias) && alias != type_name && !out.contains(&alias) {
            out.push(alias);
        }
    }
    out
}

/// The source with every `#[cfg(test)]` item's span blanked, byte for byte, so the
/// lines a site reports stay the lines the file has.
fn without_tests(source: &str) -> String {
    let mut cut: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    while let Some(found) = source[at..].find("#[cfg(test)]") {
        let start = at + found;
        at = start + "#[cfg(test)]".len();
        if start < cut.last().map_or(0, |(_, end)| *end) {
            continue;
        }
        let Some(open) = body_open(source, start) else {
            continue;
        };
        if let Some(close) = brace_span(source, open) {
            cut.push((start, close + 1));
        }
    }
    let mut out = String::with_capacity(source.len());
    let mut cursor = 0;
    for (start, end) in cut {
        out.push_str(&source[cursor..start]);
        for ch in source[start..end].chars() {
            out.push(if ch == '\n' { '\n' } else { ' ' });
        }
        cursor = end;
    }
    out.push_str(&source[cursor..]);
    out
}

/// One line of the recorded carriage debt: the pattern and type it excuses, and
/// the reason the row gives.
#[derive(Debug, PartialEq, Eq)]
pub struct CarriageRecord {
    pub pattern: String,
    pub type_name: String,
    pub reason: String,
    pub line: usize,
}

/// What the recorded array keys a row by. Spelled here so the table and the
/// report cannot drift apart.
fn carriage_key(pattern: &str, type_name: &str) -> String {
    format!("{pattern} | {type_name}")
}

/// The rows a surface arm leaves unproven, as opposed to the ones that say the
/// surface is missing or unreadable — recorded debt excuses the first kind only.
fn unproven_carriage(gap: &Option<SurfaceGap>) -> bool {
    matches!(
        gap,
        Some(SurfaceGap::RouteRefuses { .. })
            | Some(SurfaceGap::HandBuiltBody { .. })
            | Some(SurfaceGap::RouteShapeUnproven { .. })
            | Some(SurfaceGap::KindNeverBuilt { .. })
            | Some(SurfaceGap::KindShapeUnproven { .. })
    )
}

/// The identity a carriage row is keyed by: the route pattern, or the frame kind
/// under `FRAME_SURFACE`.
fn carriage_surface(emitter: &Emitter) -> String {
    match emitter {
        Emitter::Route(pattern) => (*pattern).to_string(),
        Emitter::Frame(kind) | Emitter::Card { frame: kind, .. } => {
            format!("{FRAME_SURFACE}{kind}")
        }
    }
}

/// The recorded rows, read one per line without a JSON dependency the way
/// `refusal` reads its table. `None` means the file could not be opened at all;
/// an empty `Vec` means the debt is gone, which is a different answer.
fn load_carriage(root: &Path) -> Option<Vec<CarriageRecord>> {
    let text = fs::read_to_string(root.join(CARRIAGE_TABLE)).ok()?;
    let mut rows = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let Some(row) = array_row(raw.trim_start()) else {
            continue;
        };
        let mut parts = row.splitn(3, '|').map(str::trim);
        rows.push(CarriageRecord {
            pattern: parts.next().unwrap_or("").to_string(),
            type_name: parts.next().unwrap_or("").to_string(),
            reason: parts.next().unwrap_or("").to_string(),
            line: index + 1,
        });
    }
    Some(rows)
}

/// What the recorded array says about one row's outcome. A row that carries its
/// bytes has to leave the array; a row still unproven is tolerated; a row missing
/// from the array leaves its gap as new debt.
#[derive(Debug, PartialEq, Eq)]
enum CarriageVerdict {
    Held,
    Retired { line: usize, key: String },
    Unrecorded,
}

fn carriage_verdict(
    record: Option<&CarriageRecord>,
    gap: &Option<SurfaceGap>,
) -> Option<CarriageVerdict> {
    let record = record?;
    if gap.is_none() {
        return Some(CarriageVerdict::Retired {
            line: record.line,
            key: carriage_key(&record.pattern, &record.type_name),
        });
    }
    if unproven_carriage(gap) {
        return Some(CarriageVerdict::Held);
    }
    Some(CarriageVerdict::Unrecorded)
}

/// The contents of a JSON string element that starts a line, or `None` for a
/// line holding no element: the array is read by shape, without a parser.
fn array_row(line: &str) -> Option<String> {
    let end = line.find('"')?;
    if !line[..end].bytes().all(|byte| byte.is_ascii_whitespace()) {
        return None;
    }
    let mut index = end + 1;
    while index < line.len() {
        match line.as_bytes()[index] {
            b'\\' => index += 2,
            b'"' => return Some(line[end + 1..index].to_string()),
            _ => index += 1,
        }
    }
    None
}

fn find_carriage(root: &Path, pattern: &str, type_name: &str) -> Option<CarriageRecord> {
    load_carriage(root)?
        .into_iter()
        .find(|row| row.pattern == pattern && row.type_name == type_name)
}

fn table_finding(line: usize, message: String) -> Finding {
    Finding {
        file: CARRIAGE_TABLE.to_string(),
        line,
        rule: RULE,
        message,
        weight: 1,
    }
}

/// The recorded array against the live table: a row that cannot be read as
/// `pattern | type | reason`, one naming no READY row, and one repeated are all
/// defects, because each lets a missing claim look like a retired one.
pub fn carriage_findings(root: &Path) -> Vec<Finding> {
    let Some(rows) = load_carriage(root) else {
        return vec![table_finding(
            1,
            format!(
                "{CARRIAGE_TABLE} cannot be read, so the carriage arm has no recorded debt \
                    to compare against"
            ),
        )];
    };
    let live: BTreeSet<String> = wireparity_table::READY
        .iter()
        .map(|row| carriage_key(&carriage_surface(&row.emitter), row.rust_type))
        .collect();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    for row in &rows {
        if row.pattern.is_empty()
            || !row.pattern.starts_with('/')
            || row.type_name.is_empty()
            || row.reason.is_empty()
        {
            out.push(table_finding(
                row.line,
                format!(
                    "row {:?} is not `pattern | rust type | reason`, so nothing can retire it \
                     by name",
                    row
                ),
            ));
            continue;
        }
        let key = carriage_key(&row.pattern, &row.type_name);
        if !seen.insert(key.clone()) {
            out.push(table_finding(
                row.line,
                format!(
                    "{key} is recorded twice, so a row the edit lost reads like a row the \
                        burn-down retired"
                ),
            ));
        }
        if !live.contains(&key) {
            out.push(table_finding(
                row.line,
                format!("{key} is recorded and no READY row names it any more"),
            ));
        }
    }
    out
}

/// How much recorded carriage debt the tree still carries, for the verdict line.
pub fn carriage_recorded_count(root: &Path) -> usize {
    load_carriage(root).map_or(0, |rows| rows.len())
}

/// The surface finding for one row, which is owed whether or not its shapes agree:
/// an agreeing pair on an unmounted surface is the finding this gate exists to
/// catch, and the shapes tell a reader nothing about it.
fn surface_findings(root: &Path, pair: &PairView, emitter: &Emitter) -> Vec<Finding> {
    let gap = surface_gap(root, emitter, pair.rust_type);
    let record = find_carriage(root, &carriage_surface(emitter), pair.rust_type);
    match carriage_verdict(record.as_ref(), &gap) {
        Some(CarriageVerdict::Retired { line, key }) => {
            return vec![table_finding(
                line,
                format!("{key} carries its row now: the array only shrinks"),
            )];
        }
        Some(CarriageVerdict::Held) => return Vec::new(),
        _ => {}
    }
    let Some(gap) = gap else {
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
        SurfaceGap::KindNeverBuilt { kind, declared_at } => format!(
            "{} claims frame kind {kind:?}, which {declared_at:?} declares and no kernel \
             code ever builds: a constant is not an emitter",
            pair.rust_type
        ),
        SurfaceGap::KindShapeUnproven {
            kind,
            site,
            type_name,
        } => format!(
            "{} claims frame kind {kind:?} and no value at {site:?} is tied to \
             {type_name}, so the kind's bytes are this row's on paper only",
            pair.rust_type
        ),
        SurfaceGap::NoShapeAtSite { site, type_name } => format!(
            "{} claims a card shaped at {site:?}, which never handles {type_name} as a value",
            pair.rust_type
        ),
        SurfaceGap::RouteRefuses { handler } => format!(
            "{} claims {} and {handler:?} answers it with no payload: mounted is not carried",
            pair.rust_type,
            emitter.claim()
        ),
        SurfaceGap::HandBuiltBody { handler, type_name } => format!(
            "{} claims {} and the only bytes at {handler:?} are a json! literal {type_name} does \
             not own",
            pair.rust_type,
            emitter.claim()
        ),
        SurfaceGap::RouteShapeUnproven { handler, type_name } => format!(
            "{} claims {} and no value at {handler:?} is tied to {type_name}, so the route's \
             bytes are this row's on paper only",
            pair.rust_type,
            emitter.claim()
        ),
        SurfaceGap::NoRouteHandler(pattern) => format!(
            "{} claims {pattern:?}, which is mounted with no handler defined in the host, so \
             the claim has no site to check",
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

    /// A taxonomy holding the one kind the frame fixtures below claim.
    fn write_taxonomy(root: &Path, kind: &str) {
        write(
            root,
            KIND_FILE,
            &format!("pub const WIRE_NAMES: [&str; 1] = [\n    \"{kind}\",\n];\n"),
        );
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

    /// A `pub const` line in a producer module is a taxonomy entry, not a frame
    /// somebody builds: a READY row promoted onto one claims bytes nothing sends.
    #[test]
    fn a_declared_kind_nothing_builds_is_a_gap() {
        let root = fixture_root("kind-declared-never-built");
        write_taxonomy(&root, "graph_delta");
        write(
            &root,
            KIND_WRITERS[0],
            "pub mod kind {\n    pub const GRAPH_DELTA: &str = \"graph_delta\";\n}\n",
        );
        write(
            &root,
            KIND_WRITERS[1],
            "pub const NOTHING: &str = \"notice\";\n",
        );
        let gap = surface_gap(&root, &Emitter::Frame("graph_delta"), "Delta");
        assert!(
            matches!(
                gap,
                Some(SurfaceGap::KindNeverBuilt {
                    kind: "graph_delta",
                    ..
                })
            ),
            "a declared kind with no construction site read as produced: {gap:?}"
        );
    }

    /// The producer file's own comment is not a send, either: the arm reads code,
    /// so a doc mention of the constant cannot stand in for a construction.
    #[test]
    fn a_kind_named_only_in_prose_is_never_built() {
        let root = fixture_root("kind-named-in-prose");
        write_taxonomy(&root, "graph_delta");
        write(
            &root,
            KIND_WRITERS[0],
            "pub mod kind {\n    pub const GRAPH_DELTA: &str = \"graph_delta\";\n}\n",
        );
        write(
            &root,
            KIND_WRITERS[1],
            "pub const NOTHING: &str = \"notice\";\n",
        );
        write(
            &root,
            "Core/crates/agent/src/run.rs",
            "// kind::GRAPH_DELTA ships the next wave.\nfn idle() {}\n",
        );
        let gap = surface_gap(&root, &Emitter::Frame("graph_delta"), "Delta");
        assert!(
            matches!(gap, Some(SurfaceGap::KindNeverBuilt { .. })),
            "a comment read as an emitter: {gap:?}"
        );
    }

    /// A frame built only inside `#[cfg(test)]` is a fixture, and a fixture is not a
    /// producer: the row would claim bytes no run ever sends.
    #[test]
    fn a_kind_built_only_in_a_test_module_is_never_built() {
        let root = fixture_root("kind-built-in-tests");
        write_taxonomy(&root, "graph_delta");
        write(
            &root,
            KIND_WRITERS[0],
            "pub mod kind {\n    pub const GRAPH_DELTA: &str = \"graph_delta\";\n}\n",
        );
        write(
            &root,
            KIND_WRITERS[1],
            "pub const NOTHING: &str = \"notice\";\n",
        );
        write(
            &root,
            "Core/crates/agent/src/run.rs",
            "use reasonix_contract::agentgraph::Delta;\n#[cfg(test)]\nmod tests {\n    fn sample() -> Delta {\n        Delta { nodes: Vec::new() }\n    }\n}\n",
        );
        let gap = surface_gap(&root, &Emitter::Frame("graph_delta"), "Delta");
        assert!(
            matches!(gap, Some(SurfaceGap::KindNeverBuilt { .. })),
            "a test fixture read as an emitter: {gap:?}"
        );
    }

    /// Naming the kind is half the claim: the frame has to carry the row's type, or
    /// the pair is compared and the row's bytes belong to nobody.
    #[test]
    fn a_built_frame_that_never_handles_the_type_is_a_gap() {
        let root = fixture_root("kind-built-type-absent");
        write_taxonomy(&root, "graph_delta");
        write(
            &root,
            KIND_WRITERS[0],
            "pub mod kind {\n    pub const GRAPH_DELTA: &str = \"graph_delta\";\n}\n",
        );
        write(
            &root,
            KIND_WRITERS[1],
            "pub const NOTHING: &str = \"notice\";\n",
        );
        write(
            &root,
            "Core/crates/agent/src/run.rs",
            "fn send(sink: &dyn Sink) {\n    sink.emit(Event {\n        kind: kind::GRAPH_DELTA.to_owned(),\n        ..Event::default()\n    });\n}\n",
        );
        let gap = surface_gap(&root, &Emitter::Frame("graph_delta"), "Delta");
        let Some(SurfaceGap::KindShapeUnproven {
            kind: "graph_delta",
            site,
            type_name,
        }) = &gap
        else {
            panic!("a frame without the row's type read as carried: {gap:?}");
        };
        assert_eq!(
            (site.as_str(), type_name.as_str()),
            ("Core/crates/agent/src/run.rs:3", "Delta")
        );
    }

    /// The type is carried under the name the file imports it as, which is how the
    /// kernel spells a wire type that collides with a local one.
    #[test]
    fn a_built_frame_carries_its_row_under_an_alias() {
        let root = fixture_root("kind-built-under-alias");
        write_taxonomy(&root, "graph_delta");
        write(
            &root,
            KIND_WRITERS[0],
            "pub mod kind {\n    pub const GRAPH_DELTA: &str = \"graph_delta\";\n}\n",
        );
        write(
            &root,
            KIND_WRITERS[1],
            "pub const NOTHING: &str = \"notice\";\n",
        );
        write(
            &root,
            "Core/crates/agent/src/run.rs",
            "use reasonix_contract::agentgraph::Delta as GraphDelta;\nfn send(sink: &dyn Sink) {\n    sink.emit(Event {\n        kind: kind::GRAPH_DELTA.to_owned(),\n        graph: Some(GraphDelta { nodes: Vec::new() }),\n        ..Event::default()\n    });\n}\n",
        );
        assert_eq!(
            surface_gap(&root, &Emitter::Frame("graph_delta"), "Delta"),
            None
        );
    }

    /// A card's bytes are shaped at its own site, so its kind arm stops at the
    /// construction: the type tie is the site's to prove.
    #[test]
    fn a_cards_kind_arm_stops_at_the_construction() {
        let root = fixture_root("card-kind-built");
        write_taxonomy(&root, "graph_delta");
        write(
            &root,
            KIND_WRITERS[0],
            "pub mod kind {\n    pub const GRAPH_DELTA: &str = \"graph_delta\";\n}\n",
        );
        write(
            &root,
            KIND_WRITERS[1],
            "pub const NOTHING: &str = \"notice\";\n",
        );
        write(
            &root,
            "Core/crates/agent/src/run.rs",
            "fn send(sink: &dyn Sink) {\n    sink.emit(Event {\n        kind: kind::GRAPH_DELTA.to_owned(),\n        graph: Some(Delta { nodes: Vec::new() }),\n        ..Event::default()\n    });\n}\n",
        );
        assert_eq!(
            surface_gap(
                &root,
                &Emitter::Card {
                    frame: "graph_delta",
                    site: "Core/crates/agent/src/run.rs",
                },
                "Delta"
            ),
            None
        );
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
                let view = PairView {
                    go_file: row.go_file,
                    go_type: row.go_type,
                    ts_file: row.ts_file,
                    ts_type: row.ts_type,
                    rust_file: row.rust_file,
                    rust_type: row.rust_type,
                    fields: row.fields,
                };
                surface_findings(&root(), &view, &row.emitter)
                    .into_iter()
                    .map(|finding| {
                        format!("{}:{} → {}", row.rust_file, row.rust_type, finding.message)
                    })
                    .next()
            })
            .collect();
        assert!(
            unproven.is_empty(),
            "READY rows with an unproven, unrecorded emitter:\n{}",
            unproven.join("\n")
        );
    }

    /// A mounted pattern whose every arm refuses carries nothing, whatever its
    /// shapes agree about: this is the row the old arm passed on mounting alone.
    #[test]
    fn a_mounted_pattern_that_only_refuses_is_not_carriage() {
        assert_eq!(
            surface_gap(&root(), &Emitter::Route("/device"), "DeviceView"),
            Some(SurfaceGap::RouteRefuses {
                handler: "Core/crates/serve/src/router.rs:683".to_string()
            })
        );
    }

    /// `json!` bytes are a payload no declared Rust type owns, so the row's field
    /// set is not what the route sends.
    #[test]
    fn a_json_literal_is_not_a_carried_type() {
        assert_eq!(
            surface_gap(&root(), &Emitter::Route("/skills"), "SkillEntry"),
            Some(SurfaceGap::HandBuiltBody {
                handler: "Core/crates/serve/src/skill_routes.rs:98".to_string(),
                type_name: "SkillEntry".to_string()
            })
        );
    }

    /// A body that decodes the row's type carries it inbound: an arm answering a
    /// status is not a refusal to carry.
    #[test]
    fn a_decoded_request_body_is_carriage() {
        assert_eq!(
            surface_gap(&root(), &Emitter::Route("/changes/stage"), "StageBody"),
            None
        );
    }

    /// Recorded debt is tolerated while it holds, has to leave the array once the
    /// route carries, and never excuses a surface that is missing outright.
    #[test]
    fn recorded_carriage_debt_only_covers_what_it_records() {
        let record = CarriageRecord {
            pattern: "/x".to_string(),
            type_name: "Row".to_string(),
            reason: "unproven".to_string(),
            line: 3,
        };
        let refuses = Some(SurfaceGap::RouteRefuses {
            handler: "f.rs:1".to_string(),
        });
        assert_eq!(
            carriage_verdict(Some(&record), &refuses),
            Some(CarriageVerdict::Held)
        );
        assert_eq!(
            carriage_verdict(Some(&record), &None),
            Some(CarriageVerdict::Retired {
                line: 3,
                key: "/x | Row".to_string()
            })
        );
        assert_eq!(
            carriage_verdict(Some(&record), &Some(SurfaceGap::Unmounted("/x"))),
            Some(CarriageVerdict::Unrecorded)
        );
        assert_eq!(carriage_verdict(None, &refuses), None);
    }

    /// The committed array is read the way the gate reads it: every row parses, is
    /// unique, names a live READY pair, and its surface is a mounted route or a
    /// declared frame kind.
    #[test]
    fn the_committed_carriage_array_is_credible() {
        let r = root();
        assert!(
            carriage_findings(&r).is_empty(),
            "recorded carriage debt is not readable: {:?}",
            carriage_findings(&r)
        );
        let rows = load_carriage(&r).expect("the array is committed");
        assert_eq!(carriage_recorded_count(&r), rows.len());
        let mounted = mounted_routes(&r).expect("the mounted inventory reads");
        let kinds = frame_kinds(&r).expect("the declared frame taxonomy reads");
        for row in &rows {
            match row.pattern.strip_prefix(FRAME_SURFACE) {
                Some(kind) => assert!(
                    kinds.contains(kind),
                    "{} is recorded and no taxonomy lists it",
                    row.pattern
                ),
                None => assert!(
                    mounted.contains(&crate::ports::canonical(&row.pattern)),
                    "{} is recorded and not mounted",
                    row.pattern
                ),
            }
        }
    }

    /// A table that cannot be read, a row shaped wrong, and a row no live pair
    /// names are each a finding: an absent array must not read as a paid one.
    #[test]
    fn an_unreadable_or_stale_carriage_array_reports_itself() {
        let paid = fixture_root("carriage-paid");
        let unreadable = carriage_findings(&paid);
        assert_eq!(unreadable.len(), 1, "{unreadable:?}");
        assert_eq!(unreadable[0].file, CARRIAGE_TABLE);
        write(&paid, CARRIAGE_TABLE, "[\n]\n");
        assert!(
            carriage_findings(&paid).is_empty(),
            "an empty array is a debt paid in full"
        );

        let stale = fixture_root("carriage-stale");
        write(
            &stale,
            CARRIAGE_TABLE,
            "[\n  \"/no/such/pair | Ghost | nothing behind it\",\n  \"no-split-line\"\n]\n",
        );
        let found = carriage_findings(&stale);
        assert_eq!(found.len(), 2, "{found:?}");
    }
}
