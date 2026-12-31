//! Controller-port parity gate (audit B4).
//!
//! Replaces the retired `go/types` frontend-parity matrix. Host registrations
//! are extracted from the `.route("...")` calls in `Core/crates/serve/src` that
//! the composition root actually merges; the ports the desktop shell actually
//! calls are extracted from path literals in `GUI/desktop-tauri/src/port`. The
//! gate compares both directions: host routes no frontend module drives (host
//! minus frontend), and shell call sites the kernel never mounts (frontend
//! calls minus host). The reverse side splits in two: a port under a prefix the
//! serve crate declares as non-kernel is answered by the host process and owes
//! no kernel mount, so it is recorded apart from kernel debt, not as it. Each
//! direction has its own array in the recorded baseline, and each only shrinks:
//! a newly undriven host route, a newly unmounted shell port, or a newly
//! unclassified one fails the gate; a baseline entry the tree no longer reproduces is
//! a finished gap and fails it too, so the file cannot hide new debt inside rows
//! that were already paid.
//!
//! A family the router never merges is not a registration: reading `.route(`
//! literals alone let a written-but-unmounted family satisfy the gate, so the
//! inventory is the reachable subset and an unreachable family fails the
//! command instead of disappearing from the counts.
//!
//! The reverse direction needs a narrower frontend rule than the forward one.
//! A subtractend tolerates noise, a minuend turns noise into failures, so the
//! reverse side counts only HTTP call sites — a path in the first argument of
//! `SsePort`/`SseHub`'s own verbs, or of a request-target global (`fetch`,
//! `EventSource`) — not every literal in a port module. Raw `fetch` belongs
//! there: the hub's bootstrap paths skip the verb helpers, and
//! `/studio/update-mode` was driven that way when #400 mounted the route the
//! shell had been calling since porting.
//!
//! Being an argument is not the same as holding the path, so the first argument
//! is read through one structural step: an identifier resolves to the `const`
//! or `let` declared in the call's own function body. A body is found from
//! braces, never from indentation, and the step stops at that boundary — a
//! parameter may shadow an outer constant of the same name, and a path handed in
//! by the caller belongs to that caller, not to this module.
//!
//! A call site under one of the two catch-all bases the shell composes is read
//! through the prefix rather than excused by it. `/rt/{pane}` is trimmed by
//! `route_runtime` before the runtime mux answers, so the deeper spelling names
//! the same capability and pairs as it; `/host/settings/...` dispatches into a
//! mux whose mounts the inventory never names, so its call sites are refused by
//! name. Dropping either shape silently was the escape: re-spelling a declared
//! port onto a catch-all base hid the call, which retired its `unmounted` row
//! with nothing mounted, and trimming the row then read as paid debt.
//!
//! A piece of a concatenated argument resolves the same way: an identifier
//! piece reads its own binding, and a pure call piece reads the body of the
//! same-named function or method this module defines. A resolution joins the
//! caller's spelling only when it is rooted — an absolute path or a
//! base-composed template — or a query helper's `?root=` would glue onto the
//! route it decorates.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use crate::manifest::repo_root;

const HOST_DIR: &str = "Core/crates/serve/src";
const FRONTEND_DIR: &str = "GUI/desktop-tauri/src/port";
const BASELINE: &str = "xtask/port-parity-baseline.json";
/// The one declaration of which path prefixes the kernel's router never answers.
/// Reading it here rather than repeating it keeps the gate's third baseline array
/// and the serve crate's own stale-prefix guard from drifting apart.
const PREFIX_AUTHORITY: &str = "Core/crates/serve/src/route_proxy.rs";
const PREFIX_MARKER: &str = "NON_KERNEL_PREFIXES";
/// The composition root: the module whose merge calls decide which family the
/// assembled router answers.
const ROOT_FILE: &str = "router.rs";
/// The call shape a route literal is registered through.
const ROUTE_CALL: &str = ".route(";

/// Strip a literal query string from an already interpolation-cleaned segment.
fn strip_query(cleaned: &str) -> &str {
    cleaned.split('?').next().unwrap_or(cleaned)
}

/// Remove `${...}` interpolation from a path segment, leaving the literal
/// parts that surrounded it. The group is skipped as a unit, so a nested
/// template's own `${...}` cannot end it early.
fn clean_segment(seg: &str) -> String {
    let chars: Vec<char> = seg.chars().collect();
    let mut out = String::new();
    let mut p = 0;
    while p < chars.len() {
        if chars[p] == '$' && chars.get(p + 1) == Some(&'{') {
            p = skip_interpolation(&chars, p + 2);
            continue;
        }
        out.push(chars[p]);
        p += 1;
    }
    out
}

/// Normalize a route path to a comparable shape: the query string is stripped
/// and every parameter segment (`{id}`, `${id}`, `this.rt`, ...) collapses to
/// `:param` so `/runtimes/{id}/close` matches `/runtimes/${encodeURIComponent(id)}/close`.
pub fn canonical(raw: &str) -> String {
    let segments: Vec<&str> = raw.split('/').filter(|s| !s.is_empty()).collect();
    let mut out = String::new();
    for (idx, seg) in segments.iter().enumerate() {
        let cleaned = strip_query(&clean_segment(seg)).to_string();
        // Param-ness reads the skeleton, not the raw segment: the interpolation
        // a query tail carries must not turn a literal head into a param.
        let is_param = seg.starts_with('{')
            || seg.starts_with("${")
            || seg.starts_with('$')
            || cleaned.contains('.')
            || cleaned.is_empty();
        // A leading `${base}` segment is the base-URL prefix, not a route port.
        if idx == 0 && cleaned.is_empty() {
            continue;
        }
        out.push('/');
        if is_param {
            out.push_str(":param");
        } else {
            out.push_str(&cleaned);
        }
    }
    out
}

/// Prefix-mount catch-alls under `/rt/` are prefix routers, not individual
/// controller ports, so they are excluded from the parity comparison.
fn is_catch_all(route: &str) -> bool {
    route.starts_with("/rt/")
}

/// The scan's inventory, for tests that compare a reading with the old scan.
/// A tree with no composition root is a scan failure, not an empty inventory.
#[cfg(test)]
fn host_routes(root: &Path) -> BTreeSet<String> {
    host_scan(root)
        .expect("fixture tree carries its composition root")
        .routes
}

/// A route family the router never merges, with what it would have contributed.
pub struct Unmerged {
    /// Source path relative to `HOST_DIR`.
    pub file: String,
    /// The declaring function's name.
    pub function: String,
    /// `.route("...")` literals the body carries.
    pub literals: usize,
    /// Inventory paths the family owns.
    pub routes: Vec<String>,
}

/// The host side of the gate read against the composition root.
pub struct HostScan {
    /// Paths the reachable families register.
    pub routes: BTreeSet<String>,
    /// Families written but never merged; non-empty fails the gate.
    pub unmerged: Vec<Unmerged>,
    /// Families recognised, merged or not; a scan seeing none proves nothing.
    pub families: usize,
}

/// Why the host scan could not answer, carried as an identity the caller reads
/// instead of a sentence it would have to match.
#[derive(Debug, PartialEq, Eq)]
pub enum ScanError {
    /// `HOST_DIR` or its `router.rs` could not be read, so no merge can be
    /// judged and no route may be claimed.
    MissingRoot,
    /// `PREFIX_AUTHORITY` carries no readable `NON_KERNEL_PREFIXES` list, so no
    /// shell port may be excused a mount.
    MissingPrefixAuthority,
}

impl ScanError {
    /// The dotted code the gate prints; the prose is only its projection.
    pub fn code(&self) -> &'static str {
        match self {
            ScanError::MissingRoot => "ports.scan.composition-root-missing",
            ScanError::MissingPrefixAuthority => "ports.scan.non-kernel-authority-missing",
        }
    }
}

/// The prefixes the kernel's router declares it never answers.
///
/// The list is read from the declaration's own bracket group in the masked
/// source, so a commented-out or quoted copy of the constant cannot answer for
/// the real one. An unreadable or empty declaration is a scan failure: with no
/// authority, every shell port is owed a mount, and a silent empty reading would
/// let a port leave the debt arrays by deleting the constant.
pub fn non_kernel_prefixes(root: &Path) -> Result<Vec<String>, ScanError> {
    let Ok(body) = fs::read_to_string(root.join(PREFIX_AUTHORITY)) else {
        return Err(ScanError::MissingPrefixAuthority);
    };
    let masked = mask(&body);
    let Some(at) = find_word(&masked, PREFIX_MARKER) else {
        return Err(ScanError::MissingPrefixAuthority);
    };
    let Some((open, close)) = declared_group(&masked, at) else {
        return Err(ScanError::MissingPrefixAuthority);
    };
    let prefixes: Vec<String> = string_literals(&body[open..close])
        .into_iter()
        .filter(|lit| lit.starts_with('/'))
        .collect();
    if prefixes.is_empty() {
        return Err(ScanError::MissingPrefixAuthority);
    }
    Ok(prefixes)
}

/// A standalone marker in masked bytes, by byte offset.
fn find_word(masked: &[u8], want: &str) -> Option<usize> {
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let needle = want.as_bytes();
    let mut p = 0;
    while p + needle.len() <= masked.len() {
        if masked[p..p + needle.len()] == *needle
            && !p.checked_sub(1).is_some_and(|q| word(masked[q]))
            && !masked.get(p + needle.len()).is_some_and(|&c| word(c))
        {
            return Some(p);
        }
        p += 1;
    }
    None
}

/// The `&[ … ]` group declaring the constant named at `at`, as byte offsets.
fn declared_group(masked: &[u8], at: usize) -> Option<(usize, usize)> {
    let equals = masked[at..].iter().position(|&c| c == b'=')? + at;
    let open = masked[equals..].iter().position(|&c| c == b'[')? + equals;
    let mut depth = 0usize;
    let mut p = open;
    while p < masked.len() {
        match masked[p] {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some((open + 1, p));
                }
            }
            _ => {}
        }
        p += 1;
    }
    None
}

/// Whether `route` sits under `prefix` at a segment boundary.
///
/// A plain prefix test would file `/remotes/wsl` under `/remote`: the two share
/// their first seven characters, and one is a kernel family while the other is
/// the host's relay surface. `route_proxy.rs` compares the same way for the same
/// reason.
fn under_prefix(route: &str, prefix: &str) -> bool {
    route
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether a shell port falls under any declared non-kernel prefix.
fn outside_kernel(route: &str, prefixes: &[String]) -> bool {
    prefixes.iter().any(|p| under_prefix(route, p))
}

/// The reverse direction's debt split by where the answer is supposed to live.
struct AbsentSplit<'a> {
    /// Shell ports the kernel's own router is expected to mount.
    unmounted: Vec<&'a str>,
    /// Shell ports a non-kernel component answers, so no mount is ever owed.
    outside: Vec<&'a str>,
}

impl<'a> AbsentSplit<'a> {
    fn new(absent: &BTreeSet<&'a str>, prefixes: &[String]) -> Self {
        let (outside, unmounted): (Vec<&'a str>, Vec<&'a str>) = absent
            .iter()
            .copied()
            .partition(|port| outside_kernel(port, prefixes));
        AbsentSplit { unmounted, outside }
    }
}

/// Live entries of one category that no baseline array carries: new debt.
fn fresh_of<'a>(live: &[&'a str], recorded: &BTreeSet<String>) -> Vec<&'a str> {
    live.iter()
        .copied()
        .filter(|port| !recorded.contains(*port))
        .collect()
}

/// Inventory and reachability in one walk, so the two readings can never
/// disagree. Test sidecars (`*_tests.rs`), inline `#[cfg(test)]` modules and
/// whole-line comments are cut the way the serve route census cuts them, so the
/// exclusions cannot drift between the inventory and the merge check.
pub fn host_scan(root: &Path) -> Result<HostScan, ScanError> {
    let sources = host_sources(root);
    let composed = sources
        .iter()
        .find(|src| src.file == ROOT_FILE)
        .ok_or(ScanError::MissingRoot)?;
    let reached = reached(composed, &sources);
    let mut routes = BTreeSet::new();
    let mut unmerged = Vec::new();
    let mut families = 0usize;
    for src in &sources {
        routes.extend(src.loose.iter().cloned());
        for shape in &src.shapes {
            if !shape.family {
                routes.extend(shape.routes.iter().cloned());
                continue;
            }
            families += 1;
            if reached.contains(&shape.name) {
                routes.extend(shape.routes.iter().cloned());
            } else {
                unmerged.push(Unmerged {
                    file: src.file.clone(),
                    function: shape.name.clone(),
                    literals: shape.literals,
                    routes: shape.routes.clone(),
                });
            }
        }
    }
    Ok(HostScan {
        routes,
        unmerged,
        families,
    })
}

/// The pre-reachability reading: every `.route("...")` literal in a production
/// serve source, merged or not. A test oracle, not a gate path — the equality
/// between it and `host_scan` is what proves the merge walk dropped nothing.
#[cfg(test)]
fn literal_routes(root: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    scan_literals(&root.join(HOST_DIR), &mut out);
    out
}

#[cfg(test)]
fn scan_literals(dir: &Path, out: &mut BTreeSet<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            scan_literals(&path, out);
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.ends_with(".rs") || name.ends_with("_tests.rs") {
            continue;
        }
        let Ok(body) = fs::read_to_string(&path) else {
            continue;
        };
        for lit in route_literals(&production(&body)) {
            if let Some(route) = lit.route {
                out.insert(route);
            }
        }
    }
}

fn host_sources(root: &Path) -> Vec<Source> {
    let mut out = Vec::new();
    collect_sources(&root.join(HOST_DIR), Path::new(""), &mut out);
    out.sort_by(|a, b| a.file.cmp(&b.file));
    out
}

fn collect_sources(dir: &Path, rel: &Path, out: &mut Vec<Source>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(OsStr::to_str) else {
            continue;
        };
        if path.is_dir() {
            collect_sources(&path, &rel.join(name), out);
            continue;
        }
        if !name.ends_with(".rs") || name.ends_with("_tests.rs") {
            continue;
        }
        let Ok(body) = fs::read_to_string(&path) else {
            continue;
        };
        out.push(Source::new(&rel.join(name), &body));
    }
}

/// A name is mounted when the composition root reaches it: defined or called in
/// `router.rs`, or called by a body that is itself mounted. Mounting reads call
/// shape, so a mention in a comment or a string never claims a family; and it
/// reads the name, so one reached name mounts every same-named builder — the
/// over-mounting side, since a false hole would blame a lane that merged.
fn reached(root: &Source, sources: &[Source]) -> BTreeSet<String> {
    let mut bodies: BTreeMap<&str, Vec<&Shape>> = BTreeMap::new();
    for src in sources {
        for shape in &src.shapes {
            bodies.entry(&shape.name).or_default().push(shape);
        }
    }
    let mut seen = root.roots.clone();
    let mut queue: Vec<&str> = root.roots.iter().map(String::as_str).collect();
    while let Some(name) = queue.pop() {
        for shape in bodies.get(name).into_iter().flatten() {
            for call in &shape.calls {
                if seen.insert(call.clone()) {
                    queue.push(call.as_str());
                }
            }
        }
    }
    seen
}

/// A function read out of one production source.
struct Shape {
    name: String,
    /// The return type names `Router` and the body carries a `.route("...")`,
    /// so this is a family the composition root is expected to merge.
    family: bool,
    /// `.route("...")` literals the body owns, kept and rejected alike.
    literals: usize,
    /// Inventory paths the body owns.
    routes: Vec<String>,
    /// Names the body calls: how a merge reaches a nested sub-router.
    calls: BTreeSet<String>,
}

/// One scanned source under `HOST_DIR`.
struct Source {
    /// Path relative to `HOST_DIR`, naming the file a human has to open.
    file: String,
    shapes: Vec<Shape>,
    /// Paths from literals outside every function: a file-level builder.
    loose: Vec<String>,
    /// Names this source defines or calls; the seed of the merge walk.
    roots: BTreeSet<String>,
}

impl Source {
    fn new(file: &Path, body: &str) -> Self {
        let text = production(body);
        let masked = mask(&text);
        let spans = fn_spans(&masked);
        let mut shapes: Vec<Shape> = spans
            .iter()
            .map(|span| Shape {
                name: span.name.clone(),
                family: span.mux,
                literals: 0,
                routes: Vec::new(),
                calls: BTreeSet::new(),
            })
            .collect();
        let mut roots: BTreeSet<String> = spans.iter().map(|span| span.name.clone()).collect();
        let mut loose = Vec::new();
        for lit in route_literals(&text) {
            let owner = innermost(&spans, lit.at);
            let Some(route) = lit.route else {
                if let Some(i) = owner {
                    shapes[i].literals += 1;
                }
                continue;
            };
            match owner {
                Some(i) => {
                    shapes[i].literals += 1;
                    shapes[i].routes.push(route);
                }
                None => loose.push(route),
            }
        }
        for call in call_sites(&masked) {
            roots.insert(call.name.clone());
            if let Some(i) = innermost(&spans, call.at) {
                shapes[i].calls.insert(call.name);
            }
        }
        for shape in &mut shapes {
            shape.family &= shape.literals > 0;
        }
        Source {
            file: file.display().to_string().replace('\\', "/"),
            shapes,
            loose,
            roots,
        }
    }
}

/// The smallest function body holding `at`.
fn innermost(spans: &[Span], at: usize) -> Option<usize> {
    let mut best: Option<(usize, usize)> = None;
    for (idx, span) in spans.iter().enumerate() {
        if at < span.start || at >= span.end {
            continue;
        }
        let width = span.end - span.start;
        if best.is_none_or(|(_, held)| width < held) {
            best = Some((idx, width));
        }
    }
    best.map(|(idx, _)| idx)
}

/// Production text: everything before the first `#[cfg(test)]`, minus the lines
/// that are only a comment.
fn production(body: &str) -> String {
    let cut = match body.find("#[cfg(test)]") {
        Some(at) => &body[..at],
        None => body,
    };
    cut.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// One `.route("...")` literal: where it sits and what it contributes.
struct Literal {
    at: usize,
    /// `None` when canonicalization rejects the literal, so the family still
    /// counts the call it made without adding a path.
    route: Option<String>,
}

fn route_literals(text: &str) -> Vec<Literal> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(call) = text[from..].find(ROUTE_CALL) {
        let at = from + call;
        let after = &text[at + ROUTE_CALL.len()..];
        if let Some(quote) = after.find('"') {
            let lit: String = after[quote + 1..]
                .chars()
                .take_while(|&c| c != '"')
                .collect();
            let route = canonical(&lit);
            // A `{*rest}` tail answers a subtree, not one port, so no
            // frontend module calls it by name.
            let kept = (!route.is_empty() && !is_catch_all(&route) && !lit.contains("{*"))
                .then_some(route);
            out.push(Literal { at, route: kept });
        }
        from = at + ROUTE_CALL.len();
    }
    out
}

/// Blank string, char and comment bytes with spaces at their own offsets, so
/// the brace and call walk reads structure instead of what a literal says.
/// A byte that only looks like an opener — the `r` of `route`, the `'` of a
/// lifetime — stays visible, or the identifiers the walk is built on vanish.
fn mask(text: &str) -> Vec<u8> {
    let b = text.as_bytes();
    let mut out = b.to_vec();
    let mut i = 0;
    while i < b.len() {
        let run = match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => Some(blank_line(b, i)),
            b'/' if b.get(i + 1) == Some(&b'*') => Some(block_comment(b, i)),
            b'"' => quoted(b, i),
            // A lifetime spells the same and opens nothing: only a literal
            // closes within one character, so `&'a str` stays visible.
            b'\'' => char_literal(b, i),
            b'r' => raw_string(b, i),
            _ => None,
        };
        let Some(stop) = run else {
            i += 1;
            continue;
        };
        blank(&mut out, i, stop);
        i = stop;
    }
    out
}

/// Index after a `"…"` run opened at `open`, refusing to cross a newline so a
/// stray quote cannot swallow the rest of a file.
fn quoted(b: &[u8], open: usize) -> Option<usize> {
    let mut p = open + 1;
    while p < b.len() && b[p] != b'\n' {
        if b[p] == b'\\' {
            p += 2;
            continue;
        }
        if b[p] == b'"' {
            return Some(p + 1);
        }
        p += 1;
    }
    None
}

/// Index after a one-character `'x'` or `'\n'` literal, or `None` for a
/// lifetime or an escaped-codepoint literal, whose braces stay counted.
fn char_literal(b: &[u8], open: usize) -> Option<usize> {
    let mut p = open + 1;
    if b.get(p) == Some(&b'\\') {
        p += 1;
    }
    p += 1;
    (b.get(p) == Some(&b'\'')).then_some(p + 1)
}

/// Index after a `//` comment.
fn blank_line(b: &[u8], open: usize) -> usize {
    let mut p = open;
    while p < b.len() && b[p] != b'\n' {
        p += 1;
    }
    p
}

/// Index after a `/* … */` comment, tracking the nesting Rust allows.
fn block_comment(b: &[u8], open: usize) -> usize {
    let mut p = open + 2;
    let mut depth = 1usize;
    while p < b.len() && depth > 0 {
        if b[p..].starts_with(b"/*") {
            depth += 1;
            p += 2;
        } else if b[p..].starts_with(b"*/") {
            depth -= 1;
            p += 2;
        } else {
            p += 1;
        }
    }
    p
}

/// Index after an `r"…"`, `r#"…"#` run, or `None` when `r` starts an identifier.
fn raw_string(b: &[u8], open: usize) -> Option<usize> {
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    if open > 0 && word(b[open - 1]) {
        return None;
    }
    let mut hashes = 0usize;
    let mut p = open + 1;
    while b.get(p) == Some(&b'#') {
        hashes += 1;
        p += 1;
    }
    if b.get(p) != Some(&b'"') {
        return None;
    }
    let mut q = p + 1;
    loop {
        if q >= b.len() {
            return Some(b.len());
        }
        if b[q] == b'"'
            && b.get(q + 1..).is_some_and(|rest| {
                rest.len() >= hashes && rest[..hashes].iter().all(|&c| c == b'#')
            })
        {
            return Some(q + 1 + hashes);
        }
        q += 1;
    }
}

fn blank(out: &mut [u8], from: usize, to: usize) {
    for byte in out.iter_mut().take(to).skip(from) {
        if *byte != b'\n' {
            *byte = b' ';
        }
    }
}

/// One function definition: its name, whether it hands back a `Router`, and the
/// byte range of its brace-matched body.
struct Span {
    name: String,
    mux: bool,
    start: usize,
    end: usize,
}

/// Every `fn` in a masked source, outermost first.
fn fn_spans(masked: &[u8]) -> Vec<Span> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(at) = keyword(masked, i, b"fn") {
        let name_at = skip_blank(masked, at + 2);
        let Some((name, after)) = ident(masked, name_at) else {
            i = at + 2;
            continue;
        };
        let Some(paren) = masked[after..].iter().position(|&c| c == b'(') else {
            i = at + 2;
            continue;
        };
        let Some(after_params) = close_paren(masked, after + paren) else {
            i = at + 2;
            continue;
        };
        let Some(open) = body_brace(masked, after_params) else {
            i = after_params;
            continue;
        };
        let Some(end) = close_brace(masked, open) else {
            i = open + 1;
            continue;
        };
        let mux = names_router(&masked[after_params..open]);
        out.push(Span {
            name,
            mux,
            start: open + 1,
            end,
        });
        i = open + 1;
    }
    out
}

/// Index of the next standalone keyword occurrence: masked text has already
/// blanked literals, so only the boundaries need checking.
fn keyword(masked: &[u8], from: usize, want: &[u8]) -> Option<usize> {
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut p = from;
    while p + want.len() <= masked.len() {
        let head = !p
            .checked_sub(1)
            .is_some_and(|q| masked.get(q).is_some_and(|&c| word(c)));
        let tail = !matches!(masked.get(p + want.len()), Some(&c) if word(c));
        if head && tail && masked[p..p + want.len()] == *want {
            return Some(p);
        }
        p += 1;
    }
    None
}

/// The identifier starting at `at`, with the index after it.
fn ident(masked: &[u8], at: usize) -> Option<(String, usize)> {
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    if !masked.get(at).is_some_and(|&c| word(c)) {
        return None;
    }
    let mut p = at;
    while p < masked.len() && word(masked[p]) {
        p += 1;
    }
    std::str::from_utf8(&masked[at..p])
        .ok()
        .map(|s| (s.to_owned(), p))
}

/// Index after the `)` closing the `(` at `open`.
fn close_paren(masked: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0isize;
    let mut p = open;
    while p < masked.len() {
        match masked[p] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(p + 1);
                }
            }
            _ => {}
        }
        p += 1;
    }
    None
}

/// Index of the body's `{`, rejecting a trait signature and a `where` clause's
/// braces by stopping at a `;` first.
fn body_brace(masked: &[u8], from: usize) -> Option<usize> {
    let mut p = from;
    while p < masked.len() {
        match masked[p] {
            b'{' => return Some(p),
            b';' => return None,
            _ => p += 1,
        }
    }
    None
}

/// Index after the `}` matching the `{` at `open`.
fn close_brace(masked: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0isize;
    let mut p = open;
    while p < masked.len() {
        match masked[p] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(p + 1);
                }
            }
            _ => {}
        }
        p += 1;
    }
    None
}

/// Whether a signature tail declares a `Router` return type.
fn names_router(tail: &[u8]) -> bool {
    let arrow = tail
        .windows(2)
        .rposition(|w| w == b"->")
        .map(|at| at + 2)
        .unwrap_or(tail.len());
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut p = arrow;
    while p + 6 <= tail.len() {
        if &tail[p..p + 6] == b"Router"
            && !matches!(p.checked_sub(1).and_then(|q| tail.get(q)), Some(&c) if word(c))
            && !matches!(tail.get(p + 6), Some(&c) if word(c))
        {
            return true;
        }
        p += 1;
    }
    false
}

/// One call site: the offset of the callee and the name it spells.
struct Call {
    at: usize,
    name: String,
}

/// Every `name(…)` in a masked source, skipping the callee a `fn name(…)`
/// defines. A turbofish is read through its angle list, so `mux::<State>()`
/// still names `mux`.
fn call_sites(masked: &[u8]) -> Vec<Call> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut defined = false;
    while i < masked.len() {
        let Some((name, after)) = ident(masked, i) else {
            i += 1;
            continue;
        };
        let at = i;
        i = after;
        if masked.get(i).is_some_and(|&c| c == b'<') {
            i = close_angle(masked, i).unwrap_or(i);
        }
        let is_fn = name == "fn";
        let called = !is_fn && !defined && masked.get(skip_blank(masked, i)) == Some(&b'(');
        defined = is_fn;
        if called {
            out.push(Call { at, name });
        }
    }
    out
}

/// Index after the `>` closing the `<` at `open`, bailing on a comparison.
fn close_angle(masked: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut p = open;
    while p < masked.len() {
        match masked[p] {
            b'<' => depth += 1,
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(p + 1);
                }
            }
            b'(' | b')' | b';' | b'{' | b'}' => return None,
            _ => {}
        }
        p += 1;
    }
    None
}

fn skip_blank(masked: &[u8], mut at: usize) -> usize {
    while masked.get(at).is_some_and(u8::is_ascii_whitespace) {
        at += 1;
    }
    at
}

/// Frontend calls: path literals in non-test, non-mock port modules. One half
/// of the forward direction's subtractend, whose noise only ever hides a gap.
pub fn frontend_routes(root: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    scan_frontend(&root.join(FRONTEND_DIR), &mut out);
    out
}

/// The same tree read as call sites: paths passed to a port verb or handed to a
/// stream opener, the shape the shell uses to address the kernel. The reverse direction's minuend,
/// where a bare literal (`"utf-8"`, a slashed sentence) reads as a phantom port.
pub fn frontend_ports(root: &Path) -> BTreeSet<String> {
    port_scan(root).ports
}

/// The call-site reading, with the dispatcher spellings it carried. The gate
/// refuses on those rather than leaving them out of `{ports}`: a port the
/// pairing cannot see at all is a debt row a re-spelling can retire.
pub fn port_scan(root: &Path) -> PortScan {
    let mut ports = BTreeSet::new();
    let mut dispatcher = Vec::new();
    scan_frontend_calls(&root.join(FRONTEND_DIR), &mut ports, &mut dispatcher);
    PortScan { ports, dispatcher }
}

/// Both readings of the shell, since each sees a spelling the other misses: a
/// bare literal catches a path held in a constant, a call site catches one
/// assembled by concatenation. A route neither reading addresses is undriven.
pub fn driven_routes(root: &Path) -> BTreeSet<String> {
    let mut out = frontend_routes(root);
    out.extend(frontend_ports(root));
    out
}

fn for_each_port_module(dir: &Path, visit: &mut dyn FnMut(&Path, &str)) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            for_each_port_module(&path, visit);
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.ends_with(".ts") || name.ends_with(".test.ts") || name.starts_with("mock") {
            continue;
        }
        let Ok(body) = fs::read_to_string(&path) else {
            continue;
        };
        visit(&path, &body);
    }
}

fn scan_frontend(dir: &Path, out: &mut BTreeSet<String>) {
    for_each_port_module(dir, &mut |_, body| {
        for lit in string_literals(body) {
            let route = canonical(&lit);
            if route != "/" && route.starts_with('/') {
                out.insert(route);
            }
        }
    });
}

/// Pull `"..."` and `` `...` `` string literals out of a source body.
fn string_literals(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = body.chars().peekable();
    while let Some(quote) = chars.next() {
        if quote != '"' && quote != '`' {
            continue;
        }
        let mut lit = String::new();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(escaped) = chars.next() {
                    lit.push(escaped);
                }
                continue;
            }
            if c == quote {
                break;
            }
            lit.push(c);
        }
        out.push(lit);
    }
    out
}

/// Host registrations no frontend module drives: host minus frontend.
pub fn undriven<'a>(host: &'a BTreeSet<String>, frontend: &BTreeSet<String>) -> BTreeSet<&'a str> {
    host.iter()
        .filter(|route| !frontend.contains(*route))
        .map(String::as_str)
        .collect()
}

/// Baseline entries the tree no longer reproduces: gaps that were paid and left
/// recorded. Slack like this is not inert, because a new gap written over a paid
/// one is indistinguishable from the debt the file was meant to carry.
fn paid_debt<'a>(
    baseline: impl IntoIterator<Item = &'a String>,
    live: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let live: BTreeSet<&'a str> = live.into_iter().collect();
    baseline
        .into_iter()
        .filter(|entry| !live.contains(entry.as_str()))
        .cloned()
        .collect()
}

/// Verbs taking a path as their first argument: the `SseHttp` set `SsePort`
/// inherits (`sse_http.ts`) and the same-named `SseHub` pair (`hub.ts`), all
/// called through a `this.` receiver.
const PORT_VERBS: [&str; 10] = [
    "get",
    "getUntil",
    "post",
    "post0",
    "postMaybe",
    "postAcked",
    "patch",
    "put0",
    "del",
    "del0",
];

/// What a call site spelled under a catch-all base addresses.
enum Dispatcher {
    /// The composed base itself: a URL that reaches a dispatcher and names no
    /// port, so neither direction judges it.
    Base,
    /// The capability behind the runtime prefix, which `route_runtime` trims
    /// before the runtime mux answers: one host route's other spelling.
    Capability(String),
    /// A machine-scope tail with no inventory row to resolve to, so pairing it
    /// by name would file debt no mount can ever pay.
    Opaque(String),
}

/// Reads one call site through the catch-all bases `scan_host` skips. The
/// runtime prefix is presentation and resolves away; a machine-scope tail is
/// reported, because excusing it silently is what let a re-spelling retire a
/// debt row.
fn under_dispatcher(route: &str) -> Option<Dispatcher> {
    if route == "/rt" || route == "/host/settings" {
        return Some(Dispatcher::Base);
    }
    if let Some(tail) = route.strip_prefix("/rt/") {
        return match tail.split_once('/') {
            Some((_, deeper)) if !deeper.is_empty() => {
                Some(Dispatcher::Capability(format!("/{deeper}")))
            }
            _ => Some(Dispatcher::Base),
        };
    }
    if let Some(tail) = route.strip_prefix("/host/settings/") {
        let segments: Vec<&str> = tail.split('/').filter(|s| !s.is_empty()).collect();
        // `machine.rs` pins `runtime/{id}` ahead of a pane's own tail, so that
        // pair is the base and anything past it is the machine mux's route.
        let pane_base = segments.len() == 2 && segments[0] == "runtime";
        return Some(if pane_base {
            Dispatcher::Base
        } else {
            Dispatcher::Opaque(route.to_string())
        });
    }
    None
}

/// The shell read as call sites, with the dispatcher spellings it carried.
pub struct PortScan {
    /// Capability routes the shell addresses, catch-all prefixes resolved away.
    ports: BTreeSet<String>,
    /// Call sites onto a catch-all base that resolve to no inventory route.
    dispatcher: Vec<String>,
}

fn scan_frontend_calls(dir: &Path, out: &mut BTreeSet<String>, dispatcher: &mut Vec<String>) {
    let openers = openers_in(dir);
    for_each_port_module(dir, &mut |_, body| {
        let scopes = Scopes::new(body);
        for site in verb_call_args(body)
            .into_iter()
            .chain(request_call_args(body))
            .chain(opener_call_args(body, &openers))
        {
            for raw in scopes.candidates(&site) {
                let route = canonical(&raw);
                if route == "/" || !route.starts_with('/') {
                    continue;
                }
                match under_dispatcher(&route) {
                    None => {
                        out.insert(route);
                    }
                    Some(Dispatcher::Base) => {}
                    Some(Dispatcher::Capability(inner)) => {
                        out.insert(inner);
                    }
                    Some(Dispatcher::Opaque(spelled)) => {
                        if !dispatcher.contains(&spelled) {
                            dispatcher.push(spelled);
                        }
                    }
                }
            }
        }
    });
}

/// One request-target argument, kept with its position so an identifier
/// argument can be traced to the binding that gave it its value.
struct ArgSite {
    /// Char offset of the argument's first byte in the module body.
    at: usize,
    text: String,
}

/// The lexical shape of one port module: which braces nest inside which, what
/// each `const`/`let` was assigned, and which bodies a same-module call names.
struct Scopes {
    chars: Vec<char>,
    /// Brace regions with whether each opens a function body, plus the whole
    /// file as the outermost region.
    blocks: Vec<Block>,
    bindings: Vec<Binding>,
    callables: Vec<Callable>,
    /// Parameters whose annotation closes their value to a set of literals.
    unions: Vec<Union>,
}

/// One `{ … }` region and whether a parameter list precedes it, which is what
/// makes it a scope a binding can hide behind.
type Block = (usize, usize, bool);

/// A `const`/`let` binding and the expression it was given.
struct Binding {
    name: String,
    /// Char offset of the declarator keyword.
    at: usize,
    /// Char range of the right-hand side.
    rhs: (usize, usize),
}

/// A function a same-module call piece can resolve to, with its declared
/// parameter list and body ranges.
struct Callable {
    name: String,
    /// Char range inside the declared parameter list.
    params: (usize, usize),
    /// Char range between the body's braces.
    body: (usize, usize),
}

impl Scopes {
    fn new(body: &str) -> Self {
        let chars: Vec<char> = body.chars().collect();
        let bindings = bindings(&chars);
        let mut blocks = vec![(0usize, chars.len(), false)];
        blocks.extend(brace_blocks(&chars));
        let callables = callables(&chars, &blocks);
        let unions = param_unions(&chars, &blocks);
        Scopes {
            chars,
            blocks,
            bindings,
            callables,
            unions,
        }
    }

    /// The path spellings one argument can carry: its own pieces, and — for a
    /// piece that names something — the rooted spelling that namesake holds.
    fn candidates(&self, site: &ArgSite) -> Vec<String> {
        let expr: Vec<char> = site.text.chars().collect();
        let mut raws = Vec::new();
        self.path_candidates(&expr, site.at, 0, &mut raws);
        raws
    }

    /// Raw path spellings an argument expression can produce at run time.
    fn path_candidates(&self, expr: &[char], at: usize, depth: usize, out: &mut Vec<String>) {
        let ternary = split_top(expr, '?');
        if ternary.len() > 1 {
            for branch in &ternary[1..] {
                for part in split_top(branch, ':') {
                    self.path_candidates(&part, at, depth, out);
                }
            }
            return;
        }
        let mut alts: Vec<String> = vec![String::new()];
        let mut saw_literal = false;
        let mut prev_dynamic = false;
        for piece in split_top(expr, '+') {
            let t: Vec<char> = piece
                .iter()
                .copied()
                .filter(|c| !c.is_whitespace())
                .collect();
            if t.is_empty() {
                continue;
            }
            if let Some(text) = literal_text(&t) {
                // A literal tail glued onto a dynamic piece continues that
                // piece's content, not the path; stop before inventing a
                // segment no request carries (`"/tree" + q + "x=1"`).
                let continues =
                    text.starts_with('/') || text.starts_with('?') || text.starts_with('&');
                if prev_dynamic && !continues {
                    break;
                }
                match self.template_alternatives(&t, at) {
                    Some(groups) => {
                        alts = alts
                            .into_iter()
                            .flat_map(|base| groups.iter().map(move |g| base.clone() + g))
                            .collect();
                    }
                    None => {
                        for alt in alts.iter_mut() {
                            alt.push_str(&text);
                        }
                    }
                }
                saw_literal = true;
                prev_dynamic = false;
                continue;
            }
            let resolved = self.resolved_piece(&t, at, depth);
            if resolved.is_empty() {
                // A dynamic piece still addresses the route by its literal
                // parts, so `/items/` + id names `/items/:param`, not `/items`
                // alone.
                for alt in alts.iter_mut() {
                    alt.push_str("${x}");
                }
                prev_dynamic = true;
                continue;
            }
            alts = alts
                .into_iter()
                .flat_map(|base| resolved.iter().map(move |text| base.clone() + text))
                .collect();
            saw_literal = true;
            prev_dynamic = false;
        }
        if saw_literal {
            out.extend(alts);
        }
    }

    /// The spellings one template piece can carry, fanning out every `${…}` slot
    /// whose expression is a parameter typed as a closed literal union. `None`
    /// when no slot fans out, so the piece keeps reading as one atomic spelling.
    fn template_alternatives(&self, piece: &[char], at: usize) -> Option<Vec<String>> {
        if *piece.first()? != '`' {
            return None;
        }
        let end = end_of_literal(piece, 0);
        if end + 1 != piece.len() {
            return None;
        }
        let mut alts = vec![String::new()];
        let mut cur = String::new();
        let mut expanded = false;
        let mut p = 1;
        while p < end {
            if piece[p] == '\\' {
                p += 1;
                if p < end {
                    cur.push(piece[p]);
                    p += 1;
                }
                continue;
            }
            if piece[p] == '$' && piece.get(p + 1) == Some(&'{') {
                let open = p + 2;
                let close = skip_interpolation(piece, open).min(end + 1) - 1;
                let expr: Vec<char> = piece[open..close].to_vec();
                if let Some(members) = self.union_for(&expr, at) {
                    expanded = true;
                    let head = std::mem::take(&mut cur);
                    let prefix = head.as_str();
                    alts = alts
                        .into_iter()
                        .flat_map(|base| {
                            members
                                .iter()
                                .map(move |m| format!("{base}{prefix}{m}"))
                                .collect::<Vec<String>>()
                        })
                        .collect();
                } else {
                    cur.extend(piece[p..close].iter());
                    cur.push('}');
                }
                p = close + 1;
                continue;
            }
            cur.push(piece[p]);
            p += 1;
        }
        if !expanded {
            return None;
        }
        for alt in alts.iter_mut() {
            alt.push_str(&cur);
        }
        Some(alts)
    }

    /// The literal set a slot's expression is confined to: exactly one
    /// identifier naming a parameter of the body the call sits in. Nearest body
    /// wins, so an inner function's parameter shadows the outer one's.
    fn union_for(&self, expr: &[char], at: usize) -> Option<&Vec<String>> {
        let name = identifier_text(expr)?;
        self.unions
            .iter()
            .filter(|u| u.name == name && u.scope.0 < at && at < u.scope.1)
            .min_by_key(|u| u.scope.1 - u.scope.0)
            .map(|u| &u.alts)
    }

    /// The rooted raw spellings one non-literal piece resolves to: a pure call
    /// piece reads the same-named function or method body this module defines,
    /// an identifier piece reads the binding that gave it its value. Empty
    /// means the piece stays dynamic — a query helper must not glue onto the
    /// route it decorates.
    fn resolved_piece(&self, piece: &[char], at: usize, depth: usize) -> Vec<String> {
        if depth >= 4 {
            return Vec::new();
        }
        let mut raws = Vec::new();
        if let Some(name) = call_callee(piece) {
            for body in self.callable_bodies(&name) {
                for ret in self.returned(body) {
                    self.path_candidates(&ret, at, depth + 1, &mut raws);
                }
            }
        }
        if raws.is_empty()
            && let Some(binding) = self.binding_for(piece, at)
        {
            let rhs = &self.chars[binding.rhs.0..binding.rhs.1];
            self.path_candidates(rhs, at, depth + 1, &mut raws);
        }
        rooted(raws)
    }

    fn callable_bodies(&self, name: &str) -> Vec<(usize, usize)> {
        self.callables
            .iter()
            .filter(|c| c.name == name)
            .map(|c| c.body)
            .collect()
    }

    /// The expressions a callable body hands back at its own brace depth. A
    /// nested closure's return answers the closure, not the caller, so it is
    /// not read.
    fn returned(&self, body: (usize, usize)) -> Vec<Vec<char>> {
        returns_at(&self.chars, body)
            .into_iter()
            .map(|r| self.chars[r.0..r.1].to_vec())
            .collect()
    }

    /// The nearest preceding binding of a name inside the call's own function
    /// body, or `None` unless the text is exactly one identifier.
    ///
    /// The scope stops at a function boundary on purpose: a parameter may shadow
    /// an outer constant of the same name, and an argument whose value arrives
    /// from the caller names no path this module owns.
    fn binding_for(&self, expr: &[char], at: usize) -> Option<&Binding> {
        let name = identifier_text(expr)?;
        let body = self
            .blocks
            .iter()
            .filter(|b| b.2 && b.0 <= at && at < b.1)
            .min_by_key(|b| b.1 - b.0);
        let bound = match body {
            Some((start, end, _)) => (*start, *end),
            None => (0, self.chars.len()),
        };
        self.bindings
            .iter()
            .filter(|b| b.name == name && b.at < at && bound.0 <= b.at && b.at < bound.1)
            .max_by_key(|b| b.at)
    }
}

/// The `return` ranges a body hands at its own brace depth, as ranges of the
/// text it was read from.
fn returns_at(chars: &[char], body: (usize, usize)) -> Vec<(usize, usize)> {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut out = Vec::new();
    let mut depth = 0isize;
    let mut p = body.0;
    while p < body.1 {
        if matches!(chars[p], '"' | '\'' | '`') {
            p = end_of_literal(chars, p) + 1;
            continue;
        }
        match chars[p] {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
        if depth == 0
            && chars[p..].starts_with(&['r', 'e', 't', 'u', 'r', 'n'])
            && (p == body.0 || !word(chars[p - 1]))
            && chars.get(p + 6).is_none_or(|c| !word(*c))
        {
            let from = skip_ws(chars, p + 6);
            let (start, end) = rhs_range(chars, from);
            if end > start {
                out.push((start, end));
            }
            p = end;
            continue;
        }
        p += 1;
    }
    out
}

/// The whole argument as one identifier, rejecting a member or call expression:
/// `path` resolves, `this.path` and `url()` name no binding.
fn identifier_text(expr: &[char]) -> Option<String> {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let text: String = expr.iter().filter(|c| !c.is_whitespace()).collect();
    let mut chars = text.chars();
    let first = chars.next()?;
    if !text.chars().all(word) || first.is_ascii_digit() {
        return None;
    }
    Some(text)
}

/// Every balanced `{ … }` region outside a literal or comment, marked with
/// whether a parameter list or an arrow precedes it and makes it a function body.
fn brace_blocks(chars: &[char]) -> Vec<Block> {
    let mut stack: Vec<(usize, bool)> = Vec::new();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '/' if chars.get(i + 1) == Some(&'/') => i = end_of_line(chars, i),
            '/' if chars.get(i + 1) == Some(&'*') => i = end_of_block(chars, i),
            '"' | '\'' | '`' => i = end_of_literal(chars, i) + 1,
            '{' => {
                stack.push((i, opens_body(chars, i)));
                i += 1;
            }
            '}' => {
                if let Some((open, is_fn)) = stack.pop() {
                    out.push((open, i + 1, is_fn));
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

/// What sits immediately before a `{`: an arrow's head, a parameter list, or
/// neither, which is what makes the block a callable body.
enum Head {
    /// An arrow head, with no declared parameter list to read.
    Arrow,
    /// The `( … )` of a declaration's parameter list, as `(open, close)` offsets.
    Params(usize, usize),
    /// A control-flow or data block, not a body.
    Other,
}

/// The head a body brace at `open` follows. Only what lies between the previous
/// statement and the brace counts, so a header cannot reach across one.
fn body_head(chars: &[char], open: usize) -> Head {
    let mut p = open;
    let mut paren = None;
    while p > 0 {
        p -= 1;
        let c = chars[p];
        if c.is_whitespace() {
            continue;
        }
        if c == '>' && chars.get(p.wrapping_sub(1)) == Some(&'=') {
            return Head::Arrow;
        }
        if c == ')' {
            paren = Some(p);
            break;
        }
        if matches!(c, '{' | '}' | ';') {
            return Head::Other;
        }
    }
    // A return-type annotation sits between the list and the brace, so the walk
    // above crossing identifiers is expected; only a closer it reached counts.
    let Some(close) = paren else {
        return Head::Other;
    };
    let Some(head) = open_paren(chars, close) else {
        return Head::Other;
    };
    if is_control_head(chars, head) {
        return Head::Other;
    }
    Head::Params(head, close)
}

/// Whether the `{` at `open` starts a function body rather than a control-flow
/// or data block. The header immediately before it must end in a parameter list
/// or an arrow, with nothing but that header in between.
fn opens_body(chars: &[char], open: usize) -> bool {
    !matches!(body_head(chars, open), Head::Other)
}

/// The `(` matching the `)` at `close`.
fn open_paren(chars: &[char], close: usize) -> Option<usize> {
    let mut depth = 1isize;
    let mut p = close;
    while p > 0 {
        p -= 1;
        match chars[p] {
            ')' => depth += 1,
            '(' => {
                depth -= 1;
                if depth == 0 {
                    return Some(p);
                }
            }
            _ => {}
        }
    }
    None
}

/// A `( … ) {` headed by one of these is a statement, not a callable, so its
/// block is not a scope a caller's binding can hide behind.
const CONTROL_HEADS: [&str; 5] = ["if", "for", "while", "switch", "catch"];

/// Whether the `(` at `open` is preceded by a control-statement keyword.
fn is_control_head(chars: &[char], open: usize) -> bool {
    let mut p = open;
    while p > 0 {
        if !chars[p - 1].is_whitespace() {
            break;
        }
        p -= 1;
    }
    let mut start = p;
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    while start > 0 && word(chars[start - 1]) {
        start -= 1;
    }
    let head: String = chars[start..p].iter().collect();
    CONTROL_HEADS.contains(&head.as_str())
}

/// Index of the newline ending the `//` comment at `open`.
fn end_of_line(chars: &[char], open: usize) -> usize {
    let mut p = open;
    while p < chars.len() && chars[p] != '\n' {
        p += 1;
    }
    p
}

/// Index after the `*/` closing the block comment at `open`, tracking nesting.
fn end_of_block(chars: &[char], open: usize) -> usize {
    let mut p = open + 2;
    while p + 1 < chars.len() {
        if chars[p] == '*' && chars[p + 1] == '/' {
            return p + 2;
        }
        p += 1;
    }
    chars.len()
}

/// Steps one nesting level for a bracket character.
fn depth_step(depth: &mut isize, c: char) {
    match c {
        '(' | '[' | '{' => *depth += 1,
        ')' | ']' | '}' => *depth -= 1,
        _ => {}
    }
}

/// Every `const`/`let`/`var` binding in a body. Scanning resumes just after the
/// declarator, so a binding nested inside an arrow body is still read.
fn bindings(chars: &[char]) -> Vec<Binding> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let Some((_, after)) = keyword_at(chars, i) else {
            i += 1;
            continue;
        };
        if let Some((Some(name), rhs)) = initializer(chars, after) {
            out.push(Binding { name, at: i, rhs });
        }
        i = after;
    }
    out
}

/// A standalone `const`/`let`/`var` at or after `from`, with the offset after it.
fn keyword_at(chars: &[char], from: usize) -> Option<(&'static str, usize)> {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    for want in ["const", "let", "var"] {
        let w: Vec<char> = want.chars().collect();
        if from + w.len() > chars.len() || chars[from..from + w.len()] != w[..] {
            continue;
        }
        let head = from == 0 || !word(chars[from - 1]);
        let tail = !chars.get(from + w.len()).is_some_and(|&c| word(c));
        if head && tail {
            return Some((want, from + w.len()));
        }
    }
    None
}

/// The name and right-hand-side range of the declaration whose declarator ends
/// at `from`, or `None` when no top-level `=` initialises it.
fn initializer(chars: &[char], from: usize) -> Option<(Option<String>, (usize, usize))> {
    let p = skip_ws(chars, from);
    let (name, after_name) = ident_text(chars, p)?;
    let mut depth = 0isize;
    let mut q = after_name;
    while q < chars.len() {
        let c = chars[q];
        if matches!(c, '"' | '\'' | '`') {
            q = end_of_literal(chars, q) + 1;
            continue;
        }
        depth_step(&mut depth, c);
        if depth < 0 || matches!(c, ';' | '\n') {
            return Some((None, (0, 0)));
        }
        if c == '=' && depth == 0 {
            if chars.get(q + 1) == Some(&'=') || chars.get(q + 1) == Some(&'>') {
                q += 2;
                continue;
            }
            if chars
                .get(q.wrapping_sub(1))
                .is_some_and(|&c| "=<>!".contains(c))
            {
                q += 1;
                continue;
            }
            return Some((Some(name), rhs_range(chars, q + 1)));
        }
        q += 1;
    }
    Some((None, (0, 0)))
}

/// The right-hand side opened at `from`: up to the first top-level terminator.
fn rhs_range(chars: &[char], from: usize) -> (usize, usize) {
    let mut start = from;
    while matches!(chars.get(start), Some(&c) if c.is_whitespace()) {
        start += 1;
    }
    let mut depth = 0isize;
    let mut p = start;
    while p < chars.len() {
        let c = chars[p];
        if matches!(c, '"' | '\'' | '`') {
            p = end_of_literal(chars, p) + 1;
            continue;
        }
        // A terminator at depth zero ends the statement; one inside a bracket
        // — an object literal's `}` — is part of the value.
        if depth == 0 && matches!(c, ';' | '\n' | '}') {
            return (start, p);
        }
        depth_step(&mut depth, c);
        if depth < 0 {
            return (start, p);
        }
        p += 1;
    }
    (start, chars.len())
}

/// The identifier starting at `at`, with the offset after it.
fn ident_text(chars: &[char], at: usize) -> Option<(String, usize)> {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    if !chars.get(at).is_some_and(|&c| word(c)) {
        return None;
    }
    let mut p = at;
    while p < chars.len() && word(chars[p]) {
        p += 1;
    }
    Some((chars[at..p].iter().collect(), p))
}

/// A parameter whose declared type is a closed union of string literals, and
/// the body whose parameter list declared it.
struct Union {
    name: String,
    alts: Vec<String>,
    /// Char range of the function body the slot is readable inside.
    scope: (usize, usize),
}

/// Every literal-union parameter this module declares, read from the parameter
/// list of each callable body. The annotation is what bounds the set, so the
/// declaration site is the only place worth looking.
fn param_unions(chars: &[char], blocks: &[Block]) -> Vec<Union> {
    let mut out = Vec::new();
    for block in blocks.iter().filter(|b| b.2) {
        let Head::Params(open, close) = body_head(chars, block.0) else {
            continue;
        };
        for decl in split_top(&chars[open + 1..close], ',') {
            if let Some((name, alts)) = literal_union_decl(&decl) {
                out.push(Union {
                    name,
                    alts,
                    scope: (block.0, block.1),
                });
            }
        }
    }
    out
}

/// A parameter's name and the literal set its annotation allows: the identifier
/// the first top-level `:` follows, then a type that is string literals joined
/// by `|` and nothing else. `string`, an alias, or a union mixed with either
/// names no closed set, and a default makes the type unread.
fn literal_union_decl(decl: &[char]) -> Option<(String, Vec<String>)> {
    let parts = split_top(decl, ':');
    if parts.len() != 2 {
        return None;
    }
    let head = &parts[0];
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut p = head.len();
    while p > 0 && !word(head[p - 1]) {
        // An optional marker still declares one parameter; anything else closing
        // the name — `}`, `)`, a quote — means the head is a pattern, not a name.
        if !matches!(head[p - 1], '?' | '!') && !head[p - 1].is_whitespace() {
            return None;
        }
        p -= 1;
    }
    let end = p;
    while p > 0 && word(head[p - 1]) {
        p -= 1;
    }
    // A member access names the owner's property, not a parameter this body owns.
    if p == end || head.get(p.wrapping_sub(1)) == Some(&'.') {
        return None;
    }
    let name: String = head[p..end].iter().collect();
    let alts = literal_union_type(&parts[1])?;
    Some((name, alts))
}

/// The members of a type that is nothing but quoted string literals joined by
/// `|`. Any other member, including a template type, leaves the set open.
fn literal_union_type(ty: &[char]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for part in split_top(ty, '|') {
        let t: Vec<char> = part
            .iter()
            .copied()
            .filter(|c| !c.is_whitespace())
            .collect();
        if t.is_empty() {
            return None;
        }
        let quote = t[0];
        if quote != '"' && quote != '\'' {
            return None;
        }
        let close = end_of_literal(&t, 0);
        if close + 1 != t.len() || close == 1 {
            return None;
        }
        out.push(t[1..close].iter().collect());
    }
    (!out.is_empty()).then_some(out)
}

/// The first-argument text and offset of every `this.<verb>(...)` call site.
fn verb_call_args(body: &str) -> Vec<ArgSite> {
    let chars: Vec<char> = body.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 5 < chars.len() {
        let boundary = i == 0
            || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '_' || chars[i - 1] == '.');
        if !boundary || chars[i..i + 5] != ['t', 'h', 'i', 's', '.'] {
            i += 1;
            continue;
        }
        let name_start = i + 5;
        let mut j = name_start;
        while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
            j += 1;
        }
        let verb: String = chars[name_start..j].iter().collect();
        if !PORT_VERBS.contains(&verb.as_str()) {
            i = j;
            continue;
        }
        let mut k = skip_ws(&chars, j);
        if chars.get(k) == Some(&'<') {
            let Some(after) = skip_generics(&chars, k) else {
                i = j;
                continue;
            };
            k = skip_ws(&chars, after);
        }
        if chars.get(k) != Some(&'(') {
            i = j;
            continue;
        }
        let Some(close) = match_paren(&chars, k) else {
            i = j;
            continue;
        };
        out.push(ArgSite {
            at: k + 1,
            text: first_arg(&chars[k + 1..close]),
        });
        i = j;
    }
    out
}

/// Globals whose first argument is a request target. `fetch` is the plain call;
/// `EventSource` opens a stream the same way and is spelled `new EventSource(…)`.
const REQUEST_GLOBALS: [&str; 2] = ["fetch", "EventSource"];

/// The first-argument text and offset of every global request-target call.
/// The hub's bootstrap paths (`hub.ts`, `sse_network.ts`, `sse.ts`) and the
/// terminal stream (`sse_terminal.ts`) reach the loopback without an `SseHttp`
/// verb, so a route driven only that way is invisible to `verb_call_args` —
/// which is how `/studio/update-mode` stayed unmounted. A receiver-qualified
/// `.fetch(` is another object's transport, not the global.
fn request_call_args(body: &str) -> Vec<ArgSite> {
    let chars: Vec<char> = body.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let Some((name, after)) = ident_text(&chars, i) else {
            i += 1;
            continue;
        };
        if !REQUEST_GLOBALS.contains(&name.as_str()) {
            i = after;
            continue;
        }
        let prev = if i == 0 { ' ' } else { chars[i - 1] };
        if prev.is_alphanumeric() || prev == '_' || prev == '$' || prev == '.' {
            i = after;
            continue;
        }
        let open = skip_ws(&chars, after);
        if chars.get(open) != Some(&'(') {
            i = after;
            continue;
        }
        let Some(close) = match_paren(&chars, open) else {
            i = open;
            continue;
        };
        out.push(ArgSite {
            at: open + 1,
            text: first_arg(&chars[open + 1..close]),
        });
        i = close;
    }
    out
}

/// One slot a frontend function hands to a request global: which parameter the
/// global reads, and whether it calls that parameter or takes it whole.
struct Opener {
    name: String,
    /// Index into the callee's declared parameter list.
    index: usize,
    /// The global calls the slot, so the caller supplies the target's supplier.
    thunk: bool,
}

/// Every request-target opener the scanned frontend declares, each read from its
/// own module. A name a calling module declares as something that opens nothing
/// resolves to that declaration, which `opener_call_args` checks locally: a
/// callee declared elsewhere in the tree may not be the one this call reaches.
fn openers_in(dir: &Path) -> Vec<Opener> {
    let mut slots = Vec::new();
    for_each_port_module(dir, &mut |_, body| {
        slots.extend(openers_of(body).0);
    });
    slots
}

/// One module's opener slots and the callables in it that open no request.
fn openers_of(body: &str) -> (Vec<Opener>, BTreeSet<String>) {
    let chars: Vec<char> = body.chars().collect();
    let blocks = brace_blocks(&chars);
    let sites = request_call_args(body);
    let mut slots = Vec::new();
    let mut plain = BTreeSet::new();
    for callable in callables(&chars, &blocks) {
        let names = param_names(&chars, callable.params);
        let mut opened = false;
        for site in &sites {
            if site.at < callable.body.0 || site.at >= callable.body.1 {
                continue;
            }
            let Some((index, thunk)) = slot_for(&site.text, &names) else {
                continue;
            };
            slots.push(Opener {
                name: callable.name.clone(),
                index,
                thunk,
            });
            opened = true;
        }
        if !opened {
            plain.insert(callable.name);
        }
    }
    (slots, plain)
}

/// Which parameter a request global reads: the slot it names, called or taken
/// whole. Anything else — a member chain, the callee's own concatenation — is
/// text the opener owns, so the caller supplies nothing.
fn slot_for(arg: &str, names: &[String]) -> Option<(usize, bool)> {
    let text: String = arg.chars().filter(|c| !c.is_whitespace()).collect();
    let (head, thunk) = match text.strip_suffix("()") {
        Some(rest) => (rest, true),
        None => (text.as_str(), false),
    };
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut chars = head.chars();
    let first = chars.next()?;
    if !word(first) || first.is_ascii_digit() || !chars.all(word) {
        return None;
    }
    Some((names.iter().position(|n| n == head)?, thunk))
}

/// The declared parameter names of a signature, in call order. A destructured or
/// rest slot names no identifier, so it reads as an empty candidate while still
/// holding its index.
fn param_names(chars: &[char], range: (usize, usize)) -> Vec<String> {
    split_top(&chars[range.0..range.1], ',')
        .iter()
        .map(|piece| {
            piece
                .iter()
                .filter(|c| !c.is_whitespace())
                .take_while(|c| c.is_alphanumeric() || **c == '_' || **c == '$')
                .collect()
        })
        .collect()
}

/// The first-argument sites a call to a frontend opener hands over: the actual
/// filling the slot the global reads, at the caller's own offsets, so bindings
/// and closed union sets resolve in the calling module.
fn opener_call_args(body: &str, openers: &[Opener]) -> Vec<ArgSite> {
    let chars: Vec<char> = body.chars().collect();
    let (opened, plain) = openers_of(body);
    // A name this module declares for a function that opens nothing answers its
    // own calls, so crediting the tree's opener of that name would invent a port.
    let shadows: BTreeSet<String> = plain
        .into_iter()
        .filter(|name| !opened.iter().any(|o| &o.name == name))
        .collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let Some((name, after)) = ident_text(&chars, i) else {
            i += 1;
            continue;
        };
        if shadows.contains(&name) {
            i = after;
            continue;
        }
        let slots: Vec<&Opener> = openers.iter().filter(|o| o.name == name).collect();
        if slots.is_empty() {
            i = after;
            continue;
        }
        let prev = if i == 0 { ' ' } else { chars[i - 1] };
        if prev.is_alphanumeric() || prev == '_' || prev == '$' || prev == '.' {
            i = after;
            continue;
        }
        let mut open = skip_ws(&chars, after);
        if chars.get(open) == Some(&'<') {
            let Some(end) = skip_generics(&chars, open) else {
                i = after;
                continue;
            };
            open = skip_ws(&chars, end);
        }
        if chars.get(open) != Some(&'(') {
            i = after;
            continue;
        }
        let Some(close) = match_paren(&chars, open) else {
            i = open;
            continue;
        };
        let base = open + 1;
        for (index, piece) in split_top_ranges(&chars[base..close], ',')
            .into_iter()
            .enumerate()
        {
            let Some(slot) = slots.iter().find(|s| s.index == index) else {
                continue;
            };
            let span = if slot.thunk {
                produced(&chars, base + piece.0, base + piece.1)
            } else {
                vec![(base + piece.0, base + piece.1)]
            };
            for (start, end) in span {
                let at = skip_ws(&chars, start);
                if at >= end {
                    continue;
                }
                out.push(ArgSite {
                    at,
                    text: chars[at..end].iter().collect(),
                });
            }
        }
        i = close;
    }
    out
}

/// What a function value hands back: its expression body, or every `return` of a
/// block body, as ranges of the module text.
fn produced(chars: &[char], at: usize, end: usize) -> Vec<(usize, usize)> {
    let mut depth = [0isize; 3];
    let mut p = at;
    while p < end {
        let c = chars[p];
        if matches!(c, '"' | '\'' | '`') {
            p = end_of_literal(chars, p).min(end - 1) + 1;
            continue;
        }
        let top = depth.iter().all(|d| *d == 0);
        match c {
            '(' => depth[0] += 1,
            ')' => depth[0] -= 1,
            '[' => depth[1] += 1,
            ']' => depth[1] -= 1,
            '{' => depth[2] += 1,
            '}' => depth[2] -= 1,
            _ => {}
        }
        if depth.iter().any(|d| *d < 0) {
            return Vec::new();
        }
        if top && c == '=' && p + 1 < end && chars[p + 1] == '>' {
            let open = skip_ws(chars, p + 2);
            return if chars.get(open) == Some(&'{') {
                returns_at(chars, (open + 1, end))
            } else {
                vec![(open, end)]
            };
        }
        if top && c == '{' && opens_body(chars, p) {
            return returns_at(chars, (p + 1, end));
        }
        p += 1;
    }
    Vec::new()
}

fn skip_ws(chars: &[char], mut at: usize) -> usize {
    while chars.get(at).is_some_and(|c| c.is_whitespace()) {
        at += 1;
    }
    at
}

/// Index after the `>` closing the generic argument list opened at `open`.
/// A type argument carries its own delimiters (`<{ a: () => void}>`), so only a
/// `<`/`>` outside a nested pair bounds the list. A false match still needs a
/// `(` after the `>`, which the caller requires.
fn skip_generics(chars: &[char], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut nest = 0usize;
    let mut p = open;
    while p < chars.len() {
        match chars[p] {
            '"' | '\'' | '`' => p = end_of_literal(chars, p),
            '(' | '[' | '{' => nest += 1,
            ')' | ']' | '}' => {
                if nest == 0 {
                    return None;
                }
                nest -= 1;
            }
            '<' if nest == 0 => depth += 1,
            '>' if nest == 0 => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
                if depth == 0 {
                    return Some(p + 1);
                }
            }
            ';' if nest == 0 => return None,
            _ => {}
        }
        p += 1;
    }
    None
}

/// Index of the `)` matching the `(` at `open`, stepping over string literals.
fn match_paren(chars: &[char], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut p = open;
    while p < chars.len() {
        match chars[p] {
            '"' | '\'' | '`' => p = end_of_literal(chars, p),
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(p);
                }
            }
            _ => {}
        }
        p += 1;
    }
    None
}

/// Index of the quote closing the literal opened at `open`, or the length.
/// A template's interpolation group is skipped as a unit, so a nested
/// template's backticks close their own literal and the outer one survives.
fn end_of_literal(chars: &[char], open: usize) -> usize {
    let quote = chars[open];
    let mut p = open + 1;
    while p < chars.len() {
        if chars[p] == '\\' {
            p += 2;
            continue;
        }
        if quote == '`' && chars[p] == '$' && chars.get(p + 1) == Some(&'{') {
            p = skip_interpolation(chars, p + 2);
            continue;
        }
        if chars[p] == quote {
            return p;
        }
        p += 1;
    }
    chars.len()
}

/// Index after the `}` closing the interpolation group opened at `open`; a
/// quoted stretch inside it closes there, not here.
fn skip_interpolation(chars: &[char], open: usize) -> usize {
    let mut depth = 1isize;
    let mut p = open;
    while p < chars.len() {
        match chars[p] {
            '"' | '\'' | '`' => p = end_of_literal(chars, p) + 1,
            '{' => {
                depth += 1;
                p += 1;
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return p + 1;
                }
                p += 1;
            }
            _ => p += 1,
        }
    }
    chars.len()
}

/// Everything up to the first top-level comma of an argument list body.
fn first_arg(chars: &[char]) -> String {
    split_top(chars, ',')
        .into_iter()
        .next()
        .map(|part| part.iter().collect())
        .unwrap_or_default()
}

/// Split on `sep` only where nesting and literals make it a top-level operator,
/// keeping the range of each piece so a caller can read the offsets too.
fn split_top_ranges(chars: &[char], sep: char) -> Vec<(usize, usize)> {
    let mut parts: Vec<(usize, usize)> = Vec::new();
    let mut depth = [0isize; 3];
    let mut start = 0;
    let mut p = 0;
    while p < chars.len() {
        let c = chars[p];
        if c == '"' || c == '\'' || c == '`' {
            p = end_of_literal(chars, p).min(chars.len() - 1) + 1;
            continue;
        }
        match c {
            '(' => depth[0] += 1,
            ')' => depth[0] -= 1,
            '[' => depth[1] += 1,
            ']' => depth[1] -= 1,
            '{' => depth[2] += 1,
            '}' => depth[2] -= 1,
            _ => {}
        }
        let top = depth.iter().all(|d| *d <= 0);
        if top && c == sep {
            parts.push((start, p));
            start = p + 1;
        }
        p += 1;
    }
    parts.push((start, chars.len()));
    parts
}

/// Everything `split_top_ranges` cuts, as text.
fn split_top(chars: &[char], sep: char) -> Vec<Vec<char>> {
    split_top_ranges(chars, sep)
        .into_iter()
        .map(|(start, end)| chars[start..end].to_vec())
        .collect()
}

/// The callee a whole piece names when it is a plain call: `name(...)` or
/// `this.name(...)`, with no arguments read. Anything else — member chains,
/// arrow invocations — is not a shape this reader resolves.
fn call_callee(piece: &[char]) -> Option<String> {
    if *piece.last()? != ')' {
        return None;
    }
    let mut name = String::new();
    let mut p = 0;
    if piece.starts_with(&['t', 'h', 'i', 's', '.']) {
        p = 5;
    }
    while p < piece.len() {
        let c = piece[p];
        if c == '(' {
            return if name.is_empty() { None } else { Some(name) };
        }
        if !(c.is_alphanumeric() || c == '_' || c == '$') {
            return None;
        }
        name.push(c);
        p += 1;
    }
    None
}

/// Keep only spellings that could name a path on their own: an absolute route
/// or a base-composed template. Everything else — a query helper's `?root=`,
/// a relative fragment — would glue onto the route it decorates.
fn rooted(raws: Vec<String>) -> Vec<String> {
    raws.into_iter()
        .filter(|r| r.starts_with('/') || r.starts_with("${"))
        .collect()
}

/// Names that introduce a head whose parens are not a call.
const CALLABLE_STOPWORDS: [&str; 12] = [
    "if", "for", "while", "switch", "catch", "function", "return", "new", "typeof", "do", "else",
    "try",
];

/// Every named function this body declares, with its body range — both the
/// `function name(...)` form and the bare `name(...)` declaration form. A call
/// piece resolves only against these; a name with no body here stays dynamic.
fn callables(chars: &[char], blocks: &[Block]) -> Vec<Callable> {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut out = Vec::new();
    let mut p = 0;
    while p < chars.len() {
        if matches!(chars[p], '"' | '\'' | '`') {
            p = end_of_literal(chars, p) + 1;
            continue;
        }
        let mut head = p;
        if chars[p..].starts_with(&['f', 'u', 'n', 'c', 't', 'i', 'o', 'n'])
            && (p == 0 || !word(chars[p - 1]))
            && chars.get(p + 8).is_none_or(|c| !word(*c))
        {
            head = skip_ws(chars, p + 8);
        } else if p > 0 {
            let before = chars[p - 1];
            if word(before) || matches!(before, '.' | '\'' | '"') {
                p += 1;
                continue;
            }
        }
        let mut name = String::new();
        let mut q = head;
        while q < chars.len() && (chars[q].is_alphanumeric() || chars[q] == '_' || chars[q] == '$')
        {
            name.push(chars[q]);
            q += 1;
        }
        let after = skip_ws(chars, q);
        if name.is_empty()
            || CALLABLE_STOPWORDS.contains(&name.as_str())
            || chars.get(after) != Some(&'(')
        {
            p = q.max(p + 1);
            continue;
        }
        let Some(close) = match_paren(chars, after) else {
            p = q.max(p + 1);
            continue;
        };
        let mut brace = skip_ws(chars, close + 1);
        if chars.get(brace) == Some(&'<') {
            let Some(end) = skip_generics(chars, brace) else {
                p = q.max(p + 1);
                continue;
            };
            brace = skip_ws(chars, end);
        }
        // The body brace sits on the header's line; a return-type annotation
        // may lie between it and the parameter list. A `)` or `(` before the
        // brace means the paren list just closed a call, not a declaration.
        while brace < chars.len()
            && chars[brace] != '{'
            && chars[brace] != '\n'
            && chars[brace] != ';'
            && chars[brace] != '('
            && chars[brace] != ')'
            && chars[brace] != '}'
        {
            brace += 1;
        }
        if brace >= chars.len() || chars[brace] != '{' {
            p = q.max(p + 1);
            continue;
        }
        if let Some(block) = blocks.iter().find(|b| b.0 == brace) {
            out.push(Callable {
                name,
                params: (after + 1, close),
                body: (brace + 1, block.1.saturating_sub(1)),
            });
        }
        p = brace + 1;
    }
    out
}

/// The text inside a string literal that occupies a whole piece.
fn literal_text(piece: &[char]) -> Option<String> {
    let quote = *piece.first()?;
    if quote != '"' && quote != '\'' && quote != '`' {
        return None;
    }
    let end = end_of_literal(piece, 0);
    if end + 1 != piece.len() {
        return None;
    }
    let mut out = String::new();
    let mut p = 1;
    while p < end {
        if piece[p] == '\\' {
            p += 1;
            if p < end {
                out.push(piece[p]);
                p += 1;
            }
            continue;
        }
        out.push(piece[p]);
        p += 1;
    }
    Some(out)
}

/// Shell ports the kernel does not mount: frontend call sites minus host.
pub fn unmounted<'a>(host: &BTreeSet<String>, frontend: &'a BTreeSet<String>) -> BTreeSet<&'a str> {
    frontend
        .iter()
        .filter(|port| !host.contains(*port))
        .map(String::as_str)
        .collect()
}

/// The baseline array holding shell ports no kernel router is expected to answer.
const NON_KERNEL_KEY: &str = "non_kernel";

/// The reverse direction read against both arrays the baseline keeps for it.
///
/// Splitting on the declared authority rather than on a path spelling is what
/// gives the category its teeth: an entry may sit in one array or the other, so
/// moving a port between categories without moving its row reports as new debt
/// and as a finished gap at once.
struct ReverseGaps<'a> {
    fresh_unmounted: Vec<&'a str>,
    fresh_outside: Vec<&'a str>,
    slack: Vec<String>,
}

impl<'a> ReverseGaps<'a> {
    fn new(
        split: &AbsentSplit<'a>,
        unmounted: &BTreeSet<String>,
        outside: &BTreeSet<String>,
    ) -> Self {
        ReverseGaps {
            fresh_unmounted: fresh_of(&split.unmounted, unmounted),
            fresh_outside: fresh_of(&split.outside, outside),
            slack: paid_debt(unmounted, split.unmounted.iter().copied())
                .into_iter()
                .chain(paid_debt(outside, split.outside.iter().copied()))
                .collect(),
        }
    }

    fn fresh(&self) -> usize {
        self.fresh_unmounted.len() + self.fresh_outside.len()
    }
}

/// Fail the command when the non-kernel authority cannot be read. With no
/// declared list nothing may be excused a mount, so the gate reports the code
/// rather than filing every host relay port as fresh kernel debt.
fn report_prefix_authority(err: ScanError) -> ExitCode {
    eprintln!(
        "xtask ports: {} under {PREFIX_AUTHORITY}: without the declared `{PREFIX_MARKER}` list, \
         no shell port can be judged outside the kernel, so the gate cannot answer",
        err.code()
    );
    ExitCode::from(2)
}

/// Fail the command on a call site the pairing cannot resolve to a route. With
/// the shape left out of `{frontend_ports}` silently, a re-spelling retires the
/// row it stood for, so the reading refuses instead of excusing it.
fn report_dispatcher(spellings: &[String]) -> ExitCode {
    for spelled in spellings {
        eprintln!(
            "xtask ports: {FRONTEND_DIR} addresses {spelled} through a catch-all base that names \
             no host route"
        );
    }
    eprintln!(
        "xtask ports: FAILED ({} dispatcher call site{}); carry the capability on the port's own \
         base (`new SsePort(...)` + the trimmed path) or mount {spelled} in {ROOT_FILE}, so the \
         pairing still sees the port it stands for",
        spellings.len(),
        if spellings.len() == 1 { "" } else { "s" },
        spelled = spellings[0],
    );
    ExitCode::from(2)
}

fn load_baseline(root: &Path, key: &str) -> BTreeSet<String> {
    let Ok(text) = fs::read_to_string(root.join(BASELINE)) else {
        return BTreeSet::new();
    };
    let Some(at) = text.find(&format!("\"{key}\"")) else {
        return BTreeSet::new();
    };
    let rest = &text[at..];
    let Some(close) = rest.find(']') else {
        return BTreeSet::new();
    };
    string_literals(&rest[..close])
        .into_iter()
        .filter(|lit| lit.starts_with('/'))
        .map(|lit| canonical(&lit))
        .collect()
}

/// Rewrite one array of the baseline JSON in place. Everything outside the
/// brackets — the `note`, the sibling array, the closing brace — is copied
/// untouched, so the writer cannot invent a comma the document does not want.
fn replace_array(text: &str, key: &str, entries: &[&str]) -> String {
    let head = format!("\"{key}\": [");
    let Some(at) = text.find(&head) else {
        return text.to_owned();
    };
    let open = at + head.len();
    let Some(rel) = text[open..].find(']') else {
        return text.to_owned();
    };
    let close = open + rel;
    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let indent: String = text[line_start..at]
        .chars()
        .take_while(|c| c.is_ascii_whitespace())
        .collect();
    // One derived indent for both sides, so `--update` rewrites entries and
    // never layout; a reformatted baseline is churn every later lane inherits.
    let body = entries
        .iter()
        .map(|e| format!("{indent}  \"{e}\""))
        .collect::<Vec<_>>()
        .join(",\n");
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..open]);
    if !body.is_empty() {
        out.push('\n');
        out.push_str(&body);
        out.push('\n');
        out.push_str(&indent);
    }
    out.push_str(&text[close..]);
    out
}

/// The baseline is read by slicing text, not by a JSON parser (xtask carries
/// no dependencies), so a stray comma or an unbalanced bracket silently reads
/// as a shorter array and hides debt. Check the shape before trusting it.
fn baseline_shape_ok(text: &str) -> bool {
    let mut stack: Vec<char> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    let chars: Vec<char> = text.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if in_string {
            if *c == '\\' {
                escaped = !escaped;
            } else if *c == '"' && !escaped {
                in_string = false;
            } else {
                escaped = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '[' | '{' => stack.push(*c),
            ']' | '}' => {
                let opens = if *c == ']' { '[' } else { '{' };
                if stack.last() != Some(&opens) {
                    return false;
                }
                stack.pop();
            }
            ',' => {
                let Some(next) = chars[i + 1..].iter().find(|c| !c.is_whitespace()) else {
                    return false;
                };
                if matches!(next, ']' | '}' | ',') {
                    return false;
                }
            }
            _ => {}
        }
    }
    !in_string && stack.is_empty()
}

/// Fail the command on a family the router never merges. Dropping its paths
/// and passing would raise `unmounted` by exactly that many, turning a dead
/// family into somebody else's shell-port gap, so the reading is a refusal.
fn report_unmerged(unmerged: &[Unmerged]) -> Option<ExitCode> {
    if unmerged.is_empty() {
        return None;
    }
    let literals: usize = unmerged.iter().map(|gap| gap.literals).sum();
    for gap in unmerged {
        // A family of nothing but `{*rest}` mounts carries literals the
        // inventory never names, so the count and the list can disagree.
        let paths = if gap.routes.is_empty() {
            "no inventory path: every literal is a catch-all mount".to_string()
        } else {
            gap.routes.join(", ")
        };
        eprintln!(
            "xtask ports: {HOST_DIR}/{}: `{}` carries {} route literal{} the router never \
             merges: {}",
            gap.file,
            gap.function,
            gap.literals,
            if gap.literals == 1 { "" } else { "s" },
            paths
        );
    }
    eprintln!(
        "xtask ports: FAILED ({} unmerged route famil{}, {} route literal{}); merge {} in \
         {ROOT_FILE} or delete the family",
        unmerged.len(),
        if unmerged.len() == 1 { "y" } else { "ies" },
        literals,
        if literals == 1 { "" } else { "s" },
        if unmerged.len() == 1 { "it" } else { "them" }
    );
    Some(ExitCode::FAILURE)
}

/// `--update` records what the tree says now; entries the tree no longer
/// reproduces are dropped, and adding one needs `--allow-widen`, the same split
/// `xtask lint` uses so a ratchet cannot quietly grow.
pub fn run(args: &[String]) -> ExitCode {
    let root = repo_root();
    let scan = match host_scan(&root) {
        Ok(scan) => scan,
        Err(err) => {
            eprintln!(
                "xtask ports: {} under {HOST_DIR}: with no composition root to read, no host \
                 route can be claimed, so the gate cannot answer",
                err.code()
            );
            return ExitCode::from(2);
        }
    };
    if let Some(gap) = report_unmerged(&scan.unmerged) {
        return gap;
    }
    if scan.families == 0 {
        eprintln!(
            "xtask ports: FAILED (no route family recognised under {HOST_DIR}); a walk that \
             finds none inventories nothing, so the gate refuses instead of reading clean"
        );
        return ExitCode::from(2);
    }
    let host = scan.routes;
    let prefixes = match non_kernel_prefixes(&root) {
        Ok(prefixes) => prefixes,
        Err(err) => return report_prefix_authority(err),
    };
    let shell = port_scan(&root);
    if !shell.dispatcher.is_empty() {
        return report_dispatcher(&shell.dispatcher);
    }
    let ports = shell.ports;
    let driven = driven_routes(&root);
    let current = undriven(&host, &driven);
    let baseline = load_baseline(&root, "undriven");
    let absent = unmounted(&host, &ports);
    let split = AbsentSplit::new(&absent, &prefixes);
    let absent_baseline = load_baseline(&root, "unmounted");
    let outside_baseline = load_baseline(&root, NON_KERNEL_KEY);

    if args.iter().any(|a| a == "--update") {
        let widen = args.iter().any(|a| a == "--allow-widen");
        let gaps = ReverseGaps::new(&split, &absent_baseline, &outside_baseline);
        let added: Vec<&str> = current
            .iter()
            .copied()
            .filter(|r| !baseline.contains(*r))
            .chain(gaps.fresh_unmounted.iter().copied())
            .chain(gaps.fresh_outside.iter().copied())
            .collect();
        if !added.is_empty() && !widen {
            eprintln!(
                "xtask ports: --update would add {} entries ({}); pass --allow-widen with a \
                 reason",
                added.len(),
                added.join(", ")
            );
            return ExitCode::FAILURE;
        }
        let Ok(text) = fs::read_to_string(root.join(BASELINE)) else {
            eprintln!("xtask ports: {}: not readable", BASELINE);
            return ExitCode::from(2);
        };
        let mut fresh: Vec<&str> = current.iter().copied().collect();
        fresh.sort_unstable();
        let mut absent_list: Vec<&str> = split.unmounted.clone();
        absent_list.sort_unstable();
        let mut outside_list: Vec<&str> = split.outside.clone();
        outside_list.sort_unstable();
        if !text.contains(&format!("\"{NON_KERNEL_KEY}\"")) {
            eprintln!(
                "xtask ports: refusing to write {BASELINE}: it has no \"{NON_KERNEL_KEY}\" array, \
                 so the ports answered outside the kernel would be recorded as kernel debt"
            );
            return ExitCode::from(2);
        }
        let text = replace_array(&text, "undriven", &fresh);
        let text = replace_array(&text, "unmounted", &absent_list);
        let text = replace_array(&text, NON_KERNEL_KEY, &outside_list);
        if !baseline_shape_ok(&text) {
            eprintln!("xtask ports: refusing to write {BASELINE}: the document is not JSON");
            return ExitCode::from(2);
        }
        if fs::write(root.join(BASELINE), text).is_err() {
            eprintln!("xtask ports: {}: not writable", BASELINE);
            return ExitCode::from(2);
        }
        println!(
            "xtask ports: recorded {} undriven, {} unmounted, {} outside the kernel",
            fresh.len(),
            absent_list.len(),
            outside_list.len()
        );
        return ExitCode::SUCCESS;
    }

    if let Ok(committed) = fs::read_to_string(root.join(BASELINE))
        && !baseline_shape_ok(&committed)
    {
        eprintln!(
            "xtask ports: {BASELINE} is not well-formed JSON; a truncated array hides debt in \
             either direction, so re-record it with --update"
        );
        return ExitCode::FAILURE;
    }

    let fresh: Vec<&str> = current
        .iter()
        .copied()
        .filter(|route| !baseline.contains(*route))
        .collect();
    let slack = paid_debt(&baseline, current.iter().copied());
    let gaps = ReverseGaps::new(&split, &absent_baseline, &outside_baseline);

    if !fresh.is_empty() {
        for route in &fresh {
            eprintln!("xtask ports: host route {route} is not driven by the frontend");
        }
    }
    for port in &gaps.fresh_unmounted {
        eprintln!("xtask ports: shell port {port} is not mounted by the kernel");
    }
    for port in &gaps.fresh_outside {
        eprintln!(
            "xtask ports: shell port {port} sits under a prefix {PREFIX_AUTHORITY} declares \
             non-kernel, so record it in the \"{NON_KERNEL_KEY}\" array, not as kernel debt"
        );
    }
    if !fresh.is_empty() || gaps.fresh() > 0 {
        eprintln!(
            "xtask ports: FAILED ({} of {} host routes newly undriven, {} of {} shell ports \
             newly unmounted, {} of them outside the kernel); wire a caller or mount the route, \
             or record the gap in {BASELINE}",
            fresh.len(),
            host.len(),
            gaps.fresh(),
            ports.len(),
            gaps.fresh_outside.len(),
        );
        return ExitCode::FAILURE;
    }

    // A finished gap stays in the baseline: silently trimming it is how the
    // next unmounted port hides inside a file that reads as reviewed debt.
    if !slack.is_empty() || !gaps.slack.is_empty() {
        eprintln!(
            "xtask ports: FAILED ({} undriven and {} unmounted or non-kernel baseline entries no \
             longer describe the tree)",
            slack.len(),
            gaps.slack.len()
        );
        for route in &slack {
            eprintln!("xtask ports: {BASELINE} lists finished gap {route}");
        }
        for port in &gaps.slack {
            eprintln!(
                "xtask ports: {BASELINE} lists finished gap {port}; a port the kernel now mounts \
                 leaves the \"{NON_KERNEL_KEY}\" array the same way it leaves \"unmounted\""
            );
        }
        eprintln!(
            "xtask ports: a gap whose consumer is gone is closed debt, not headroom; trim it or \
             re-record the baseline with --update"
        );
        return ExitCode::FAILURE;
    }

    let driven = host.len() - current.len();
    let mounted = ports.len() - absent.len();
    println!(
        "xtask ports: OK ({} host routes, {} driven, {} baselined undriven; {} shell ports, \
         {} mounted, {} unmounted, {} outside the kernel)",
        host.len(),
        driven,
        baseline.len(),
        ports.len(),
        mounted,
        split.unmounted.len(),
        split.outside.len()
    );
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_strips_query_and_collapses_params() {
        assert_eq!(canonical("/runtimes/{id}/close"), "/runtimes/:param/close");
        assert_eq!(
            canonical("/runtimes/${encodeURIComponent(id)}/close"),
            "/runtimes/:param/close"
        );
        assert_eq!(canonical("/memory/revisions?name=abc"), "/memory/revisions");
        assert_eq!(canonical("/rt/${this.rt}"), "/rt/:param");
    }

    #[test]
    fn a_recorded_gap_the_tree_no_longer_owes_is_paid_debt() {
        let baseline: Vec<String> = ["/a", "/gone"].iter().map(|s| (*s).to_string()).collect();
        assert_eq!(paid_debt(&baseline, ["/a"].into_iter()), vec!["/gone"]);
        assert!(paid_debt(&baseline, ["/a", "/gone"].into_iter()).is_empty());
    }

    #[test]
    fn undriven_is_host_minus_frontend() {
        let host: BTreeSet<String> = ["/a".to_string(), "/b".to_string()].into_iter().collect();
        let frontend: BTreeSet<String> = ["/a".to_string()].into_iter().collect();
        let diff = undriven(&host, &frontend);
        assert_eq!(diff, ["/b"].into_iter().collect::<BTreeSet<_>>());
    }

    #[test]
    fn canonical_matches_template_and_concrete_call() {
        let host = canonical("/studio/versions/{version}/notes");
        let frontend = canonical("/studio/versions/${encodeURIComponent(version)}/notes");
        assert_eq!(host, frontend);
    }

    #[test]
    fn canonical_drops_base_prefix_and_inline_query() {
        let host = canonical("/events/replay");
        let frontend = canonical("${base}/events/replay?lastEventId=${after}");
        assert_eq!(host, frontend);
    }

    #[test]
    fn canonical_handles_trailing_interpolation_and_query() {
        let host = canonical("/studio/versions/{version}/notes");
        let frontend = canonical(
            "/studio/versions/${encodeURIComponent(version)}/notes${retry ? \"?retry=1\" : \"\"}",
        );
        assert_eq!(host, frontend);
    }

    #[test]
    fn a_subtree_mount_is_not_a_port() {
        let dir = std::env::temp_dir().join(format!("xtask-ports-prefix-{}", std::process::id()));
        let host_dir = dir.join(HOST_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::write(
            host_dir.join("router.rs"),
            "fn build() -> Router { Router::new() }\n",
        )
        .unwrap();
        fs::write(
            host_dir.join("machine.rs"),
            "Router::new().route(\"/host/settings/{*rest}\", any(dispatch))\n",
        )
        .unwrap();

        let host = host_routes(&dir);
        assert!(host.is_empty(), "a catch-all tail named a port: {host:?}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_fixture_tree_reports_only_missing_caller() {
        let dir = std::env::temp_dir().join(format!("xtask-ports-{}", std::process::id()));
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(host_dir.join("sub")).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            host_dir.join("router.rs"),
            "Router::new()\n    .route(\"/a\", get(a))\n    .route(\"/b\", get(b))\n",
        )
        .unwrap();
        fs::write(host_dir.join("router_tests.rs"), ".route(\"/test-only\")").unwrap();
        fs::write(fe_dir.join("hub.ts"), "this.get(\"/a\")\n").unwrap();
        fs::write(fe_dir.join("hub.test.ts"), "this.get(\"/b\")\n").unwrap();

        let host = host_routes(&dir);
        let frontend = frontend_routes(&dir);
        let diff = undriven(&host, &frontend);
        assert!(host.contains("/a"));
        assert!(host.contains("/b"));
        assert!(!host.contains("/test-only"));
        assert!(frontend.contains("/a"));
        assert!(!frontend.contains("/b"));
        assert_eq!(diff, ["/b"].into_iter().collect::<BTreeSet<_>>());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_shell_verb_call_to_an_unmounted_route_fails_the_reverse_check() {
        // The #400 shape: the shell posts a route no `.route()` mounts.
        let dir = temp_fixture("unmounted");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(host_dir.join("router.rs"), ".route(\"/a\", get(a))\n").unwrap();
        fs::write(
            fe_dir.join("version.ts"),
            "this.get(\"/a\")\nthis.post(\"/studio/update-mode\", { mode })\n",
        )
        .unwrap();

        let host = host_routes(&dir);
        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/studio/update-mode"),
            "verb call missed: {ports:?}"
        );
        assert_eq!(
            unmounted(&host, &ports),
            ["/studio/update-mode"].into_iter().collect::<BTreeSet<_>>()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_raw_fetch_call_to_an_unmounted_route_fails_the_reverse_check() {
        // The same shape spelled the way `hub.ts` and `sse_network.ts` do it.
        let dir = temp_fixture("raw-fetch");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            host_dir.join("router.rs"),
            ".route(\"/a\", get(a))\n.route(\"/a/{id}/answer\", post(answer))\n",
        )
        .unwrap();
        fs::write(
            fe_dir.join("hub.ts"),
            "const r = await fetch(\"/b\", { credentials: \"same-origin\" });\n    \
             await fetch(`/a/${encodeURIComponent(id)}/answer`, {});\n    \
             async fetch(request: Request) { return request; }\n",
        )
        .unwrap();

        let host = host_routes(&dir);
        let ports = frontend_ports(&dir);
        assert!(ports.contains("/b"), "raw fetch missed: {ports:?}");
        assert!(
            ports.contains("/a/:param/answer"),
            "template fetch missed: {ports:?}"
        );
        assert_eq!(
            unmounted(&host, &ports),
            ["/b"].into_iter().collect::<BTreeSet<_>>()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_runtime_prefixed_call_still_owes_its_unmounted_row() {
        // The re-spelling escape: a debt port addressed through a pane base must
        // stay visible, or retiring its row reads as a paid gap.
        let dir = temp_fixture("respelled-port");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(host_dir.join("router.rs"), ".route(\"/a\", get(a))\n").unwrap();
        fs::write(
            fe_dir.join("sse.ts"),
            "return this.postAcked(\"/rt/studio/plan-decision\", { id });\n",
        )
        .unwrap();

        let host = host_routes(&dir);
        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/plan-decision"),
            "the pane prefix hid the port: {ports:?}"
        );
        assert_eq!(
            unmounted(&host, &ports),
            ["/plan-decision"].into_iter().collect::<BTreeSet<_>>()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_runtime_prefix_resolves_to_the_route_it_rides() {
        // Both spellings are one capability: `route_runtime` trims `/rt/{pane}`,
        // so a mounted route stays mounted and owes no row either way.
        let dir = temp_fixture("pane-prefix");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            host_dir.join("router.rs"),
            ".route(\"/send\", post(send))\n.route(\"/rt/{id}/{*rest}\", any(runtime))\n",
        )
        .unwrap();
        fs::write(
            fe_dir.join("sse.ts"),
            "await fetch(`/rt/${runtimeId}/send`, { method: \"POST\" });\n",
        )
        .unwrap();

        let host = host_routes(&dir);
        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/send"),
            "the prefix was not resolved away: {ports:?}"
        );
        assert!(
            !ports.iter().any(|p| p.starts_with("/rt")),
            "a catch-all spelling paired by name: {ports:?}"
        );
        assert!(undriven(&host, &ports).is_empty(), "{host:?} vs {ports:?}");
        assert!(
            unmounted(&host, &ports).is_empty(),
            "{:?}",
            unmounted(&host, &ports)
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_composed_runtime_base_is_not_read_as_a_port() {
        // The property the skip was for: a base URL reaches a dispatcher, so
        // neither direction may file it, resolved or not.
        let dir = temp_fixture("bare-base");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(host_dir.join("router.rs"), ".route(\"/a\", get(a))\n").unwrap();
        fs::write(
            fe_dir.join("sse.ts"),
            "this.get(\"/rt\")\nthis.get(\"/rt/r1\")\nthis.get(`/rt/${id}`)\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(ports.is_empty(), "a base read as a port: {ports:?}");
        assert!(
            port_scan(&dir).dispatcher.is_empty(),
            "a base was refused rather than excused"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_machine_scope_call_site_is_refused_not_dropped() {
        // `/host/settings/{*rest}` answers from a mux the inventory never names,
        // so the pairing has no row to resolve to and must say so out loud.
        let dir = temp_fixture("machine-scope");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(host_dir.join("router.rs"), ".route(\"/a\", get(a))\n").unwrap();
        fs::write(
            fe_dir.join("sse.ts"),
            "this.get(\"/host/settings\")\nthis.get(\"/host/settings/runtime/r1\")\n\
             this.post(\"/host/settings/memory\", {})\n\
             this.post(`/host/settings/runtime/${id}/memory`, {})\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.is_empty(),
            "a machine-scope tail paired as a port: {ports:?}"
        );
        assert_eq!(
            port_scan(&dir).dispatcher,
            [
                "/host/settings/memory".to_owned(),
                "/host/settings/runtime/:param/memory".to_owned()
            ]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_shipped_tree_declares_no_dispatcher_call_site() {
        // No recorded debt row may rest on a spelling the pairing cannot see:
        // each `unmounted` entry is a call site the shell still addresses.
        let root = repo_root();
        let shell = port_scan(&root);
        assert!(
            shell.dispatcher.is_empty(),
            "a shipped call site spells a dispatcher: {:?}",
            shell.dispatcher
        );
        let ports = frontend_ports(&root);
        let unmounted = load_baseline(&root, "unmounted");
        assert!(!unmounted.is_empty(), "the debt array reads as empty");
        for port in &unmounted {
            assert!(ports.contains(port), "{port} is not a visible call site");
        }
    }

    #[test]
    fn a_generic_type_argument_does_not_hide_the_port() {
        // `hub.ts` types its calls with an object literal, whose braces used to
        // end the scan before the path was read.
        let dir = temp_fixture("generic-args");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(host_dir.join("router.rs"), ".route(\"/a\", get(a))\n").unwrap();
        fs::write(
            fe_dir.join("hub.ts"),
            "this.post<{ path: string; ok: boolean }>(\"/moved\", body)\n\
             this.get<{ revisions: Entry[] }>(\"/memory/revisions?name=\" + n)\n\
             this.post<{ run: () => void }>(\"/arrow\", body)\n\
             this.del<Map<string, Entry>>(\"/nested\", id)\n\
             this.post<void>(\"/plain\", body)\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        for expected in ["/moved", "/memory/revisions", "/arrow", "/nested", "/plain"] {
            assert!(ports.contains(expected), "missed {expected}: {ports:?}");
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_comparison_is_not_read_as_a_generic_call() {
        // Bailing on a nested closer is what keeps the widening honest: no
        // balanced `(` after the `>` means no port.
        let dir = temp_fixture("not-a-call");
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(dir.join(HOST_DIR)).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            fe_dir.join("hub.ts"),
            "if (this.get < limit) { doThing(\"/nowhere\") }; \n",
        )
        .unwrap();

        assert!(!frontend_ports(&dir).contains("/nowhere"));

        let _ = fs::remove_dir_all(&dir);
    }

    /// The shape `hub.ts:504` spells: the request target is built into a
    /// variable, so no literal sits in `fetch`'s argument at all.
    #[test]
    fn a_path_held_in_a_variable_still_names_the_port() {
        let dir = temp_fixture("bound-variable");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            host_dir.join("router.rs"),
            "fn build() -> Router { Router::new() }\n",
        )
        .unwrap();
        fs::write(
            fe_dir.join("hub.ts"),
            "  async remoteTree(host: string, window?: TreeWindow) {\n    \
             const path = `/remotes/${encodeURIComponent(host)}/tree` + treeQuery(window);\n    \
             const res = await fetch(path, { credentials: \"same-origin\" });\n    \
             if (!res.ok) await SseHub.fail(path, res);\n  }\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/remotes/:param/tree"),
            "a variable-bound fetch target was missed: {ports:?}"
        );
        assert!(
            unmounted(&host_routes(&dir), &ports).contains("/remotes/:param/tree"),
            "the shell's call is not owed a mount"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The shape `sse_terminal.ts:29` spells: an `EventSource` opens the stream
    /// directly, so no verb or `fetch` ever names the path.
    #[test]
    fn an_event_source_target_names_the_port() {
        let dir = temp_fixture("event-source");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            host_dir.join("router.rs"),
            "fn build() -> Router { Router::new() }\n",
        )
        .unwrap();
        fs::write(
            fe_dir.join("sse_terminal.ts"),
            "  streamTerminal(id: string): TerminalStream {\n    \
             const source = new EventSource(`${this.base}/terminals/${encodeURIComponent(id)}/stream`, \
             { withCredentials: true });\n    return { close: () => source.close() };\n  }\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/terminals/:param/stream"),
            "an EventSource target was missed: {ports:?}"
        );
        // A stream factory hands the URL in; nothing in its body names a path.
        assert!(
            !ports.contains("/x"),
            "a supplied url read as a port: {ports:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_supplied_url_is_not_read_as_a_port() {
        // `livestream.ts` opens `new EventSource(url(), …)` with a caller's
        // closure: the path belongs to every caller, not to this module.
        let dir = temp_fixture("supplied-url");
        fs::create_dir_all(dir.join(HOST_DIR)).unwrap();
        fs::create_dir_all(dir.join(FRONTEND_DIR)).unwrap();
        fs::write(
            dir.join(FRONTEND_DIR).join("livestream.ts"),
            "export function openLiveStream(url: () => string) {\n  \
             const next = new EventSource(url(), { withCredentials: true });\n}\n",
        )
        .unwrap();

        assert!(
            frontend_ports(&dir).is_empty(),
            "a call expression was read as a path: {:?}",
            frontend_ports(&dir)
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The shared stream opener. It opens `EventSource` on a parameter of its
    /// own, inside a closure, so no module that only calls it names a path.
    fn stream_opener_module(dir: &Path) {
        fs::write(
            dir.join(FRONTEND_DIR).join("livestream.ts"),
            "export function openLiveStream(url: () => string, onData: (raw: string) => void) {\n  \
             const open = () => {\n    \
             const next = new EventSource(url(), { withCredentials: true });\n    \
             next.onmessage = (m) => onData(m.data);\n  };\n  open();\n}\n",
        )
        .unwrap();
    }

    /// Both slot forms, in the shapes the tree spells: `muxclient.ts` hands the
    /// stream target as a thunk, and a `fetch` forwarder takes it whole, so the
    /// port belongs to the caller and to no verb or request site of its own.
    #[test]
    fn a_stream_openers_thunk_argument_names_the_port() {
        let dir = temp_fixture("opener-thunk");
        fs::create_dir_all(dir.join(HOST_DIR)).unwrap();
        fs::create_dir_all(dir.join(FRONTEND_DIR)).unwrap();
        fs::write(
            dir.join(HOST_DIR).join("router.rs"),
            "fn build() -> Router { Router::new() }\n",
        )
        .unwrap();
        stream_opener_module(&dir);
        fs::write(
            dir.join(FRONTEND_DIR).join("muxclient.ts"),
            "class M {\n  \
             sync() {\n    \
             this.stream = openLiveStream(() => \"/events/mux\", (raw) => this.hear(raw));\n  \
             }\n}\n",
        )
        .unwrap();
        // The same rule with the slot taken whole: a forwarder that hands its
        // parameter to `fetch` credits its caller's argument, not its own text.
        fs::write(
            dir.join(FRONTEND_DIR).join("http.ts"),
            "function getJson(p: string) {\n  \
             return fetch(p, { credentials: \"same-origin\" });\n}\n\
             class G {\n  \
             load() {\n    return getJson(\"/direct/poll\");\n  }\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/events/mux"),
            "a thunk-fed stream target was missed: {ports:?}"
        );
        assert!(
            ports.contains("/direct/poll"),
            "a forwarded fetch target was missed: {ports:?}"
        );
        // The second actual feeds the stream, it does not address one.
        assert!(
            !ports.contains("/hear"),
            "a data handler read as a port: {ports:?}"
        );
        // The forwarder's own parameter names no path.
        assert!(
            !ports.contains("/p"),
            "an opener's own slot read as a port: {ports:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The shape `tree_events.ts` spells: a thunk whose target is literal-headed
    /// concatenation, read by the same expression reader a verb call uses.
    #[test]
    fn a_thunk_that_concatenates_names_the_route_it_builds() {
        let dir = temp_fixture("opener-thunk-concat");
        fs::create_dir_all(dir.join(HOST_DIR)).unwrap();
        fs::create_dir_all(dir.join(FRONTEND_DIR)).unwrap();
        fs::write(
            dir.join(HOST_DIR).join("router.rs"),
            "fn build() -> Router { Router::new() }\n",
        )
        .unwrap();
        stream_opener_module(&dir);
        fs::write(
            dir.join(FRONTEND_DIR).join("tree_events.ts"),
            "export function watchTree(onChanged: () => void): () => void {\n  \
             let seen: number | null = null;\n  \
             return openLiveStream(\n    \
             () => \"/tree/events\" + (seen === null ? \"\" : `?lastEventId=${seen}`),\n    \
             (raw) => onChanged(),\n  );\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/tree/events"),
            "a concatenated thunk target was missed: {ports:?}"
        );
        assert!(
            !ports.contains("/tree/events/:param"),
            "a query tail read as a segment: {ports:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The widening reads an argument, not a promise: a slot with no closed
    /// literal set stays dynamic through an opener exactly as it does through a
    /// verb, and a name the tree also declares as something that opens nothing
    /// credits no target.
    #[test]
    fn an_opener_argument_with_no_closed_set_stays_dynamic() {
        let dir = temp_fixture("opener-dynamic");
        fs::create_dir_all(dir.join(HOST_DIR)).unwrap();
        fs::create_dir_all(dir.join(FRONTEND_DIR)).unwrap();
        fs::write(
            dir.join(HOST_DIR).join("router.rs"),
            "fn build() -> Router { Router::new() }\n",
        )
        .unwrap();
        stream_opener_module(&dir);
        fs::write(
            dir.join(FRONTEND_DIR).join("sse_boundary.ts"),
            "type Side = \"nowhere\";\n\
             class B {\n  \
             open(id: string, verb: string) {\n    \
             return openLiveStream(() => `/streams/${id}/${verb}`, this.feed);\n  \
             }\n  \
             mixed(verb: \"pause\" | Side) {\n    \
             return openLiveStream(() => `/labels/${verb}`, this.feed);\n  \
             }\n}\n",
        )
        .unwrap();
        fs::write(
            dir.join(FRONTEND_DIR).join("poller.ts"),
            "function openLiveStream(next: () => string) {\n  return next();\n}\n\
             class P {\n  \
             go() {\n    return openLiveStream(() => \"/invented\");\n  }\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        for invented in [
            "/streams/:param/pause",
            "/labels/pause",
            "/labels/nowhere",
            "/invented",
        ] {
            assert!(
                !ports.contains(invented),
                "a slot with no closed set was credited: {invented} in {ports:?}"
            );
        }
        for dynamic in ["/streams/:param/:param", "/labels/:param"] {
            assert!(
                ports.contains(dynamic),
                "the dynamic spelling was lost: {dynamic} in {ports:?}"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    /// The mux stream on the tree it belongs to: a port the shell requests and
    /// the kernel answers with nothing, so the reverse direction owes a row.
    #[test]
    fn the_mux_stream_reads_as_an_unmounted_port_on_the_real_tree() {
        let root = repo_root();
        let host = host_routes(&root);
        let ports = frontend_ports(&root);
        for path in ["/events/mux", "/tree/events"] {
            assert!(ports.contains(path), "the shell's call is not read: {path}");
        }
        let gaps = unmounted(&host, &ports);
        assert!(
            gaps.contains("/events/mux"),
            "/events/mux is reported as mounted"
        );
        assert!(
            !gaps.contains("/tree/events"),
            "/tree/events is reported as unmounted"
        );
    }

    #[test]
    fn a_parameter_is_not_a_binding() {
        // `SseHttp.get<T>(path: string)` forwards its argument to `fetch`; the
        // verb's own callers name the paths. Resolving the parameter to an
        // unrelated same-named constant would invent a port.
        let dir = temp_fixture("parameter-not-binding");
        fs::create_dir_all(dir.join(HOST_DIR)).unwrap();
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            fe_dir.join("hub.ts"),
            "const path = `/nowhere`;\nclass H {\n  \
             private async get<T>(path: string): Promise<T> {\n    \
             const res = await fetch(path, { credentials: \"same-origin\" });\n    \
             return (await res.json()) as T;\n  }\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            !ports.contains("/nowhere"),
            "a parameter bound to an out-of-scope constant: {ports:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The shape `port/sse_boundary.ts:98` spells: one template call whose last
    /// slot is a parameter typed as a union of literals. The declared set bounds
    /// what the slot can carry, so the call drives one route per member.
    #[test]
    fn a_union_typed_template_slot_names_each_route_it_carries() {
        let dir = temp_fixture("union-slot");
        fs::create_dir_all(dir.join(HOST_DIR)).unwrap();
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            dir.join(HOST_DIR).join("router.rs"),
            "fn build() -> Router { Router::new() }\n",
        )
        .unwrap();
        fs::write(
            fe_dir.join("sse_boundary.ts"),
            "class B {\n  \
             scheduleAction(id: string, verb: \"pause\" | \"resume\" | \"renew\" | \"delete\") {\n    \
             return this.post0<ScheduleBoard>(`/schedules/${encodeURIComponent(id)}/${verb}`, {});\n  \
             }\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        for verb in ["pause", "resume", "renew", "delete"] {
            let route = format!("/schedules/:param/{verb}");
            assert!(
                ports.contains(&route),
                "the union member {verb} was not credited: {ports:?}"
            );
        }
        // The call-site reading is superseded by the concrete set; the template's
        // own shape survives only in the bare-literal reading, which is what
        // still owes the `/schedules/:param/:param` unmounted row.
        assert!(
            !ports.contains("/schedules/:param/:param"),
            "the expanded call still read as an open slot: {ports:?}"
        );
        assert!(
            frontend_routes(&dir).contains("/schedules/:param/:param"),
            "the template's own shape stopped reading: {:?}",
            frontend_routes(&dir)
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The widening's other edge: a slot with no closed literal set stays
    /// dynamic, or a scanner that credits everything reads driven by default.
    #[test]
    fn a_template_slot_without_a_closed_literal_set_stays_dynamic() {
        let dir = temp_fixture("union-slot-open");
        fs::create_dir_all(dir.join(HOST_DIR)).unwrap();
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            dir.join(HOST_DIR).join("router.rs"),
            "fn build() -> Router { Router::new() }\n",
        )
        .unwrap();
        fs::write(
            fe_dir.join("sse_boundary.ts"),
            "class B {\n  \
             open(id: string, verb: string) {\n    \
             return this.post0(`/schedules/${encodeURIComponent(id)}/${verb}`, {});\n  \
             }\n  \
             alias(verb: \"pause\" | ScheduleVerb) {\n    \
             return this.post0(`/labels/${verb}`, {});\n  \
             }\n  \
             widened(verb: \"a\" | \"b\" | string) {\n    \
             return this.get(`/kinds/${verb}`);\n  \
             }\n  \
             nested(verb: string) {\n    \
             return this.post0(`/runtime/${verb}`);\n  }\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        for invented in [
            "/schedules/:param/pause",
            "/labels/pause",
            "/kinds/a",
            "/kinds/b",
        ] {
            assert!(
                !ports.contains(invented),
                "a slot with no closed set was credited: {invented} in {ports:?}"
            );
        }
        for dynamic in [
            "/schedules/:param/:param",
            "/labels/:param",
            "/kinds/:param",
        ] {
            assert!(
                ports.contains(dynamic),
                "the dynamic spelling was lost: {dynamic} in {ports:?}"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    /// A union member is credited only inside the body that declares it: the
    /// slot of an unrelated method's template answers to its own parameters.
    #[test]
    fn a_union_slot_is_read_in_its_own_body_only() {
        let dir = temp_fixture("union-slot-scope");
        fs::create_dir_all(dir.join(HOST_DIR)).unwrap();
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            dir.join(HOST_DIR).join("router.rs"),
            "fn build() -> Router { Router::new() }\n",
        )
        .unwrap();
        fs::write(
            fe_dir.join("sse_boundary.ts"),
            "class B {\n  \
             typed(verb: \"pause\") {\n    return this.post0(`/mine/${verb}`, {});\n  \
             }\n  \
             untyped(verb: string) {\n    return this.post0(`/theirs/${verb}`, {});\n  }\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/mine/pause"),
            "the declared slot was not read: {ports:?}"
        );
        assert!(
            !ports.contains("/theirs/pause"),
            "a parameter name leaked across bodies: {ports:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_binding_does_not_cross_a_function_boundary() {
        // The same name in two methods: each call answers its own body, and a
        // call with no binding of that name inside it resolves to nothing.
        let dir = temp_fixture("preceding-binding");
        fs::create_dir_all(dir.join(HOST_DIR)).unwrap();
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            fe_dir.join("hub.ts"),
            "class H {\n  \
             late() {\n    const target = `/late/call`;\n    return fetch(target, {});\n  }\n  \
             other() { return fetch(target, {}); }\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/late/call"),
            "the owning body missed: {ports:?}"
        );
        assert_eq!(
            ports.len(),
            1,
            "a sibling body borrowed the binding: {ports:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_nested_block_sees_its_own_functions_binding() {
        // Resolution follows the braces: a call inside a conditional still
        // belongs to the function that declared the path.
        let dir = temp_fixture("nested-block");
        fs::create_dir_all(dir.join(HOST_DIR)).unwrap();
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            fe_dir.join("hub.ts"),
            "async function f(ok: boolean) {\n  \
             const p = `/branch/a`;\n  \
             if (ok) { await fetch(p, {}); }\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/branch/a"),
            "a call nested in a block lost its function's binding: {ports:?}"
        );
        assert_eq!(ports.len(), 1, "an invented port: {ports:?}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_variable_built_shell_calls_read_as_ports_on_the_real_tree() {
        // Neither real path is a literal at its call site: `fetch` takes a
        // `const`, `EventSource` takes a template. The set must be complete
        // through both; the remotes tree mount stays owed, the terminals stream one is covered.
        let root = repo_root();
        let host = host_routes(&root);
        let ports = frontend_ports(&root);
        for path in ["/remotes/:param/tree", "/terminals/:param/stream"] {
            assert!(ports.contains(path), "the shell's call is not read: {path}");
        }
        let gaps = unmounted(&host, &ports);
        assert!(
            gaps.contains("/remotes/:param/tree"),
            "/remotes/:param/tree is reported as mounted"
        );
        assert!(
            !gaps.contains("/terminals/:param/stream"),
            "/terminals/:param/stream is reported as unmounted"
        );
    }

    #[test]
    fn the_object_literal_generic_surface_reads_as_ports_on_the_real_tree() {
        // The scanner reads an object-literal call site whether the route is
        // mounted or owed: move-to and auto-name are both covered surfaces.
        let root = repo_root();
        let host = host_routes(&root);
        let ports = frontend_ports(&root);
        for path in ["/tree/sessions/move-to", "/tree/sessions/auto-name"] {
            assert!(ports.contains(path), "the shell's call is not read: {path}");
        }
        let gaps = unmounted(&host, &ports);
        for path in ["/tree/sessions/move-to", "/tree/sessions/auto-name"] {
            assert!(!gaps.contains(path), "{path} is reported as unmounted");
        }
    }

    #[test]
    fn the_update_mode_surface_reads_as_driven_and_mounted() {
        // The extraction is only worth having if the call that went dark before
        // #400 shows up here as a covered surface on the real tree.
        let root = repo_root();
        let host = host_routes(&root);
        let ports = frontend_ports(&root);
        assert!(
            ports.contains("/studio/update-mode"),
            "the shell's raw fetch is not read as a port"
        );
        assert!(
            host.contains("/studio/update-mode"),
            "the kernel does not mount the mode route"
        );
        assert!(
            !unmounted(&host, &ports).contains("/studio/update-mode")
                && !undriven(&host, &ports).contains("/studio/update-mode"),
            "the mode route is reported as a gap"
        );
    }

    /// The reading this whole widening exists for: one call in the real shell
    /// drives four mounted routes, so none of them is owed an `undriven` row.
    #[test]
    fn the_schedule_action_template_drives_four_routes_on_the_real_tree() {
        let root = repo_root();
        let host = host_routes(&root);
        let driven = driven_routes(&root);
        let gaps = undriven(&host, &driven);
        for verb in ["pause", "resume", "renew", "delete"] {
            let route = format!("/schedules/:param/{verb}");
            assert!(host.contains(&route), "the kernel does not mount {route}");
            assert!(
                driven.contains(&route),
                "the shell's template call is not read: {route}"
            );
            assert!(
                !gaps.contains(route.as_str()),
                "{route} still reads undriven"
            );
        }
    }

    /// The other `undriven` row is a category, not debt: the kernel issues the
    /// wallpaper URL into a payload the shell binds straight into CSS, so no
    /// reading can ever name it and the row must stay recorded rather than be
    /// forgiven by an array nothing in the serve crate authorises.
    #[test]
    fn the_wallpaper_asset_route_stays_recorded_and_not_forgiven() {
        let root = repo_root();
        let host = host_routes(&root);
        let driven = driven_routes(&root);
        let gaps = undriven(&host, &driven);
        assert!(
            host.contains("/appearance/wallpaper/:param"),
            "the kernel no longer serves the asset route"
        );
        assert!(
            gaps.contains("/appearance/wallpaper/:param"),
            "a browser-asset route was credited without a port-layer caller: {gaps:?}"
        );
    }

    #[test]
    fn the_non_kernel_prefixes_are_read_from_the_declaration() {
        // The gate's third array is excused only by what the serve crate itself
        // declares, so the reading is pinned to that constant's own contents.
        let prefixes = non_kernel_prefixes(&repo_root()).expect("the serve crate declares them");
        assert_eq!(prefixes, vec!["/rt", "/pair", "/remote"]);
    }

    #[test]
    fn a_commented_or_empty_declaration_is_a_typed_scan_failure() {
        // Masked bytes decide, so a commented-out copy cannot answer for the
        // constant, and an empty list excuses nothing.
        let dir = temp_fixture("prefix-authority");
        let write = |body: &str| {
            let path = dir.join(PREFIX_AUTHORITY);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, body).unwrap();
        };
        write("// const NON_KERNEL_PREFIXES: &[&str] = &[\"/fake\"];\n");
        assert_eq!(
            non_kernel_prefixes(&dir).err(),
            Some(ScanError::MissingPrefixAuthority)
        );
        write("const NON_KERNEL_PREFIXES: &[&str] = &[];\n");
        assert_eq!(
            non_kernel_prefixes(&dir).err(),
            Some(ScanError::MissingPrefixAuthority)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_prefix_boundary_separates_remote_from_remotes() {
        // `/remotes` shares seven characters with `/remote`: one is a kernel
        // family whose missing mount is real debt, the other is the host relay
        // surface the serve crate declares outside its own router.
        assert!(under_prefix("/remote/relay", "/remote"));
        assert!(under_prefix("/remote", "/remote"));
        assert!(!under_prefix("/remotes/wsl", "/remote"));
        assert!(!under_prefix("/remotes/:param/tree", "/remote"));
        assert!(!under_prefix("/re", "/remote"));
    }

    #[test]
    fn a_port_answered_outside_the_kernel_is_not_kernel_debt() {
        let absent: BTreeSet<&str> = ["/remote/relay", "/remotes/wsl", "/terminals/:param/stream"]
            .into_iter()
            .collect();
        let prefixes: Vec<String> = ["/rt", "/pair", "/remote"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let split = AbsentSplit::new(&absent, &prefixes);
        assert_eq!(split.outside, vec!["/remote/relay"]);
        assert_eq!(
            split.unmounted,
            vec!["/remotes/wsl", "/terminals/:param/stream"]
        );
    }

    #[test]
    fn a_port_recorded_in_the_wrong_array_is_debt_and_a_finished_gap() {
        // The category may not become where debt disappears: a relay port left in
        // `unmounted` reports as new non-kernel debt and as a paid kernel row.
        let absent: BTreeSet<&str> = ["/remote/relay"].into_iter().collect();
        let prefixes: Vec<String> = ["/remote"].iter().map(|s| (*s).to_string()).collect();
        let split = AbsentSplit::new(&absent, &prefixes);
        let unmounted: BTreeSet<String> = ["/remote/relay"].into_iter().map(String::from).collect();
        let outside: BTreeSet<String> = BTreeSet::new();
        let gaps = ReverseGaps::new(&split, &unmounted, &outside);
        assert_eq!(gaps.fresh_outside, vec!["/remote/relay"]);
        assert!(gaps.fresh_unmounted.is_empty());
        assert_eq!(gaps.slack, vec!["/remote/relay".to_string()]);
        assert_eq!(gaps.fresh(), 1);
    }

    #[test]
    fn the_relay_ports_are_declared_outside_the_kernel_on_the_real_tree() {
        // Driven live and named outside the router by the serve crate itself, so
        // they owe a declared category rather than a row of kernel debt.
        // `/remotes/wsl` is the opposite case: the kernel mounts it, so it is in
        // neither array.
        let root = repo_root();
        let prefixes = non_kernel_prefixes(&root).expect("the serve crate declares them");
        let outside = load_baseline(&root, NON_KERNEL_KEY);
        let unmounted = load_baseline(&root, "unmounted");
        for port in [
            "/remote/relay",
            "/remote/relay/enable",
            "/remote/relay/disable",
            "/remote/relay/pair",
        ] {
            assert!(outside.contains(port), "{port} is not a declared row");
            assert!(!unmounted.contains(port), "{port} is still kernel debt");
            assert!(
                outside_kernel(port, &prefixes),
                "{port} is not under a declared prefix"
            );
        }
        assert!(
            !unmounted.contains("/remotes/wsl"),
            "the mounted WSL listing is back in the debt array"
        );
        assert!(
            !outside.contains("/remotes/wsl"),
            "a mounted route is not answered outside the kernel's router"
        );
    }

    #[test]
    fn the_committed_baseline_is_well_formed() {
        let text = fs::read_to_string(repo_root().join(BASELINE)).unwrap();
        assert!(baseline_shape_ok(&text), "{BASELINE} is not JSON");
    }

    #[test]
    fn a_rewritten_baseline_keeps_the_document_parseable() {
        let doc = "{\n  \"note\": \"a note\",\n  \"undriven\": [\"/old\"],\n  \"unmounted\": []\n}";
        let text = replace_array(doc, "undriven", &["/a", "/b"]);
        let text = replace_array(&text, "unmounted", &[]);
        assert!(
            baseline_shape_ok(&text),
            "the writer broke the document: {text}"
        );
        assert!(
            text.contains("\"note\": \"a note\""),
            "the note moved: {text}"
        );
        assert!(
            text.contains("    \"/b\"\n  ],"),
            "the writer dropped the closing bracket's indent: {text}"
        );
        assert!(
            text.contains("\"unmounted\": []\n}"),
            "an emptied array gained whitespace: {text}"
        );
    }

    #[test]
    fn a_trailing_comma_in_a_baseline_is_not_a_gate() {
        // The reader slices text, so an empty slot must fail closed rather than
        // read as a shorter array.
        assert!(!baseline_shape_ok("{\"a\": [\"/x\",]}"));
        assert!(!baseline_shape_ok("{\"a\": [\"/x\"],,\"b\": []}"));
        assert!(!baseline_shape_ok("{\"a\": [\"/x\"}"));
    }

    #[test]
    fn a_base_prefixed_template_call_matches_the_route_without_prefix() {
        // `${base}` is the composed mount point, not part of the port name.
        let dir = temp_fixture("base-template");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            host_dir.join("router.rs"),
            "fn build() -> Router { Router::new() }\n",
        )
        .unwrap();
        fs::write(
            host_dir.join("eventstream.rs"),
            ".route(\"/events/replay\", get(replay))\n",
        )
        .unwrap();
        fs::write(
            fe_dir.join("sse_subscribe.ts"),
            "await this.get(`${base}/events/replay?lastEventId=${after}`)\n",
        )
        .unwrap();

        let host = host_routes(&dir);
        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/events/replay"),
            "prefixed call missed: {ports:?}"
        );
        assert!(unmounted(&host, &ports).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_non_path_literal_in_a_port_module_is_not_a_call() {
        // The broad rule keeps `/read/write` as harmless subtractend noise;
        // the call-site rule must not turn it into a phantom port.
        let dir = temp_fixture("literal-noise");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(host_dir.join("router.rs"), ".route(\"/a\", get(a))\n").unwrap();
        fs::write(
            fe_dir.join("hub.ts"),
            "const enc = \"utf-8\"\nconst note = \"read/write\"\nthis.get(\"/a\")\n",
        )
        .unwrap();

        let broad = frontend_routes(&dir);
        let ports = frontend_ports(&dir);
        assert!(
            broad.contains("/read/write"),
            "broad rule changed: {broad:?}"
        );
        assert!(
            !ports.contains("/read/write"),
            "noise read as a call: {ports:?}"
        );
        assert!(!ports.contains("/utf-8"));
        assert!(unmounted(&host_routes(&dir), &ports).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_concatenated_verb_call_names_one_param_route() {
        let dir = temp_fixture("concat");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            host_dir.join("router.rs"),
            ".route(\"/inbox/items/{id}/retry\", post(retry))\n",
        )
        .unwrap();
        fs::write(
            fe_dir.join("sse.ts"),
            "this.post(\"/inbox/items/\" + encodeURIComponent(itemId) + \"/retry\")\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/inbox/items/:param/retry"),
            "concatenation split into fragments: {ports:?}"
        );
        assert!(
            !ports.contains("/retry"),
            "tail literal read as its own port: {ports:?}"
        );
        assert!(unmounted(&host_routes(&dir), &ports).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    /// The `toolOutput` spelling: the assembled raw carries its query on the
    /// dynamic segment, so the route is named only if the query is cut there.
    #[test]
    fn a_query_tailed_concatenation_still_names_the_param_route() {
        let dir = temp_fixture("query-tailed-concat");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            host_dir.join("history.rs"),
            ".route(\"/history/tool/{callId}\", get(tool))\n",
        )
        .unwrap();
        fs::write(
            host_dir.join("router.rs"),
            "fn build() -> Router { Router::new() }\n",
        )
        .unwrap();
        fs::write(
            fe_dir.join("sse_workspace.ts"),
            "return this.get<ToolOutputPage>(\"/history/tool/\" + encodeURIComponent(callId) + \"?\" + q);\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/history/tool/:param"),
            "a query tail hid the param route: {ports:?}"
        );
        assert!(unmounted(&host_routes(&dir), &ports).is_empty());
        let host = host_routes(&dir);
        let driven = driven_routes(&dir);
        assert!(
            undriven(&host, &driven).is_empty(),
            "a concatenated caller left the route undriven: {:?}",
            undriven(&host, &driven)
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn base_spelling_paths_are_not_ports() {
        // `/rt/:param` and `/host/settings` are composed bases answered by
        // catch-all mounts (HOST-051); neither direction names them.
        let dir = temp_fixture("base-spelling");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            host_dir.join("machine.rs"),
            ".route(\"/rt/{id}/{*rest}\", any(rt))\n.route(\"/host/settings/{*rest}\", any(s))\n",
        )
        .unwrap();
        fs::write(
            host_dir.join("router.rs"),
            "fn build() -> Router { Router::new() }\n",
        )
        .unwrap();
        fs::write(
            fe_dir.join("hub.ts"),
            "this.del(`/rt/${rt.id}`)\nthis.post(\"/host/settings\", body)\n",
        )
        .unwrap();

        assert!(host_routes(&dir).is_empty());
        let ports = frontend_ports(&dir);
        assert!(ports.is_empty(), "a base spelling named a port: {ports:?}");
        assert!(unmounted(&host_routes(&dir), &ports).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_dynamic_query_never_glues_its_tail_onto_the_path() {
        // hub.ts:385 spelling: the tail literal belongs to the dynamic piece,
        // not the path; counting `treeprogressive=1` would fail the reverse.
        let dir = temp_fixture("query-tail");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(host_dir.join("router.rs"), ".route(\"/tree\", get(tree))\n").unwrap();
        fs::write(
            fe_dir.join("hub.ts"),
            "this.get(\"/tree\" + query + (query ? \"&\" : \"?\") + \"progressive=1\")\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(ports.contains("/tree"), "path head lost: {ports:?}");
        assert_eq!(ports.len(), 1, "tail literal invented a route: {ports:?}");
        assert!(unmounted(&host_routes(&dir), &ports).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    /// The `sse_ext.ts:74` shape: `marketPath(slug)` builds the target and the
    /// verb takes the call. The builder body's return names the route.
    #[test]
    fn a_function_builder_call_names_the_param_route() {
        let dir = temp_fixture("fn-builder");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            host_dir.join("router.rs"),
            "fn build() -> Router { Router::new() }\n",
        )
        .unwrap();
        fs::write(
            fe_dir.join("sse_ext.ts"),
            "function marketPath(slug: string) {\n  \
             const [handle = \"\", name = \"\"] = slug.split(\"/\", 2);\n  \
             return \"/market/packages/\" + encodeURIComponent(handle) + \"/\" + encodeURIComponent(name);\n}\n\
             class E {\n  \
             marketDetail(slug: string, opts?: { refresh?: boolean }) {\n    \
             return this.get<MarketDetail>(marketPath(slug) + (opts?.refresh ? \"?refresh=1\" : \"\"));\n  \
             }\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/market/packages/:param/:param"),
            "a function-built target was missed: {ports:?}"
        );
        assert!(
            !ports.contains("/market/packages"),
            "the builder's head literal leaked as its own port: {ports:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// A builder whose return is not a rooted path stays dynamic: gluing a
    /// label's or a query helper's return onto the caller invents a port.
    #[test]
    fn a_builder_returning_no_path_stays_dynamic() {
        let dir = temp_fixture("fn-builder-nonpath");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(host_dir.join("router.rs"), ".route(\"/a\", get(a))\n").unwrap();
        fs::write(
            fe_dir.join("sse_ext.ts"),
            "function label(id: string) { return \"read/write\"; }\n\
             function tail(root?: string) { return root ? \"?root=\" + root : \"\"; }\n\
             class E {\n  \
             detail(id: string, root?: string) {\n    \
             return this.get<Detail>(label(id) + tail(root));\n  \
             }\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.is_empty(),
            "an unrooted builder return named a port: {ports:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The `sse_ext.ts` `askSide` spelling: the tail of `this.base + path` is a
    /// const the same body declared, so the binding the whole-argument rule
    /// already reads is owed to the piece too.
    #[test]
    fn a_member_concat_resolves_a_binding_tail() {
        let dir = temp_fixture("member-concat-binding");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            host_dir.join("router.rs"),
            "fn build() -> Router { Router::new() }\n",
        )
        .unwrap();
        fs::write(
            fe_dir.join("sse_ext.ts"),
            "class E {\n  async askSide(id: string) {\n    \
             const path = \"/side/\" + encodeURIComponent(id) + \"/ask\";\n    \
             const res = await fetch(this.base + path, { method: \"POST\" });\n  }\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/side/:param/ask"),
            "a binding tail behind a member head was missed: {ports:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The `sse_http.ts` transport: `path` is the verb's own parameter, and the
    /// callers name the routes. Resolving it would invent one port per verb.
    #[test]
    fn a_member_concat_over_a_parameter_is_not_a_port() {
        let dir = temp_fixture("member-concat-param");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(host_dir.join("router.rs"), ".route(\"/a\", get(a))\n").unwrap();
        fs::write(
            fe_dir.join("sse_http.ts"),
            "class H {\n  private async post(path: string): Promise<void> {\n    \
             const res = await fetch(this.base + path, { method: \"POST\" });\n    \
             if (!res.ok) await H.fail(path, res);\n  }\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.is_empty(),
            "a parameter tail resolved to a port: {ports:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The `muxclient.ts` shape: `fetch(this.path(conn, id))` names the route
    /// only through the method body the call resolves to.
    #[test]
    fn a_method_builder_call_names_the_param_route() {
        let dir = temp_fixture("method-builder");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(
            host_dir.join("router.rs"),
            "fn build() -> Router { Router::new() }\n",
        )
        .unwrap();
        fs::write(
            fe_dir.join("muxclient.ts"),
            "class MuxClient {\n  private path(conn: string, id: string) {\n    \
             return `/events/mux/${conn}/panes/${encodeURIComponent(id)}`;\n  }\n  \
             private async subscribe(id: string, body: unknown) {\n    \
             const res = await fetch(this.path(\"c1\", id), { method: \"PUT\", body: JSON.stringify(body) });\n    \
             return res;\n  }\n  \
             private async unsubscribe(id: string) {\n    \
             await fetch(this.path(\"c1\", id), { method: \"DELETE\" });\n  }\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/events/mux/:param/panes/:param"),
            "a method-built target was missed: {ports:?}"
        );
        assert_eq!(
            ports.len(),
            1,
            "the builder's head literal or a second spelling leaked: {ports:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// A receiver call with no same-module body names nothing: the target
    /// belongs to whatever the callee's own module holds.
    #[test]
    fn a_method_without_a_body_here_is_not_a_port() {
        let dir = temp_fixture("method-builder-missing");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(host_dir.join("router.rs"), ".route(\"/a\", get(a))\n").unwrap();
        fs::write(
            fe_dir.join("muxclient.ts"),
            "class C {\n  go(conn: string) { return fetch(this.missing(conn), {}); }\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.is_empty(),
            "a bodyless method call named a port: {ports:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The `sse.ts` workspace spellings: the query rides a nested template
    /// inside the outer one, and the outer literal is the whole route head.
    #[test]
    fn a_nested_template_names_the_head_route() {
        let dir = temp_fixture("nested-template");
        let host_dir = dir.join(HOST_DIR);
        let fe_dir = dir.join(FRONTEND_DIR);
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&fe_dir).unwrap();
        fs::write(host_dir.join("router.rs"), ".route(\"/a\", get(a))\n").unwrap();
        fs::write(
            fe_dir.join("sse.ts"),
            "class P {\n  \
             files(params: URLSearchParams) {\n    \
             return this.get<WorkspaceFiles>(`/workspace/files${params.size ? `?${params}` : \"\"}`);\n  }\n  \
             file(path: string, root?: string) {\n    \
             return this.get<WorkspaceFile>(`/workspace/file?path=${encodeURIComponent(path)}${root ? `&root=${encodeURIComponent(root)}` : \"\"}`);\n  }\n}\n",
        )
        .unwrap();

        let ports = frontend_ports(&dir);
        assert!(
            ports.contains("/workspace/files"),
            "head route lost: {ports:?}"
        );
        assert!(
            ports.contains("/workspace/file"),
            "query head lost: {ports:?}"
        );
        assert!(
            !ports.contains("/workspace/:param"),
            "an interpolated tail named a param segment: {ports:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// The four shapes the scan newly reads, each on the tree that ships it: the
    /// call sites are live, two kernel mounts are still owed, and the files
    /// listing landed with the workspace file surface.
    #[test]
    fn the_builder_shapes_read_as_unmounted_on_the_real_tree() {
        let root = repo_root();
        let host = host_routes(&root);
        let ports = frontend_ports(&root);
        for path in [
            "/market/packages/:param/:param",
            "/side/:param/ask",
            "/events/mux/:param/panes/:param",
            "/workspace/files",
        ] {
            assert!(ports.contains(path), "the shell's call is not read: {path}");
        }
        let gaps = unmounted(&host, &ports);
        for path in ["/side/:param/ask", "/events/mux/:param/panes/:param"] {
            assert!(gaps.contains(path), "{path} is reported as mounted");
        }
        assert!(
            !gaps.contains("/market/packages/:param/:param"),
            "/market/packages/:param/:param is reported as unmounted"
        );
        assert!(
            !gaps.contains("/workspace/files"),
            "/workspace/files is reported as unmounted"
        );
        // The switch and the worktree machine: each is a port the shell drives and
        // a mount the kernel now answers, so neither reading may be one-sided.
        for path in [
            "/workspace",
            "/workspace/worktree-sources",
            "/workspace/prepare",
            "/workspace/prepare/:param",
            "/workspace/prepare/:param/cancel",
        ] {
            assert!(ports.contains(path), "the shell's call is not read: {path}");
            assert!(!gaps.contains(path), "{path} is reported as unmounted");
        }
        assert!(
            !ports.contains("/workspace/:param"),
            "a nested template read as a param segment: {:?}",
            ports
                .iter()
                .filter(|p| p.starts_with("/workspace"))
                .collect::<Vec<_>>()
        );
    }

    fn temp_fixture(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("xtask-ports-{tag}-{}", std::process::id()))
    }

    /// Writes one family source under a fixture's `HOST_DIR`.
    fn fixture_source(dir: &Path, rel: &str, body: &str) {
        let path = dir.join(HOST_DIR).join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    #[test]
    fn a_family_the_root_never_merges_is_reported_and_left_out() {
        let dir = temp_fixture("unmerged-family");
        fixture_source(
            &dir,
            "router.rs",
            "fn build() -> Router {\n    Router::new()\n        .route(\"/a\", get(a))\n\
             \x20       .merge(crate::live::live_routes())\n}\n",
        );
        fixture_source(
            &dir,
            "live.rs",
            "pub(crate) fn live_routes() -> Router {\n    Router::new().route(\"/live\", get(l))\n}\n",
        );
        fixture_source(
            &dir,
            "dead.rs",
            "pub(crate) fn dead_routes() -> Router {\n    Router::new()\n        \
             .route(\"/dead\", get(d))\n        .route(\"/dead/{id}\", get(d2))\n}\n",
        );

        let scan = host_scan(&dir).unwrap();
        assert!(scan.routes.contains("/a"), "the root's own route vanished");
        assert!(scan.routes.contains("/live"), "a merged family vanished");
        assert!(
            !scan.routes.contains("/dead") && !scan.routes.contains("/dead/:param"),
            "an unmerged family still counts: {:?}",
            scan.routes
        );
        let gaps: Vec<(&str, &str, usize)> = scan
            .unmerged
            .iter()
            .map(|gap| (gap.file.as_str(), gap.function.as_str(), gap.literals))
            .collect();
        assert_eq!(gaps, vec![("dead.rs", "dead_routes", 2)]);
        assert_eq!(
            scan.unmerged[0].routes,
            vec!["/dead".to_string(), "/dead/:param".to_string()]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_family_count_reads_every_builder_holding_a_route_literal() {
        // The gate refuses a zero reading, so the counted unit is pinned: a
        // `Router` body with a literal is a family whether the root merges it
        // or not, and a root that only merges carries none of its own.
        let dir = temp_fixture("family-count");
        fixture_source(
            &dir,
            "router.rs",
            "fn build() -> Router {\n    Router::new()\n        .route(\"/a\", get(a))\n\
             \x20       .merge(crate::live::live_routes())\n}\n",
        );
        fixture_source(
            &dir,
            "live.rs",
            "pub(crate) fn live_routes() -> Router {\n    Router::new().route(\"/live\", get(l))\n}\n",
        );
        fixture_source(
            &dir,
            "dead.rs",
            "pub(crate) fn dead_routes() -> Router {\n    Router::new().route(\"/dead\", get(d))\n}\n",
        );
        assert_eq!(host_scan(&dir).unwrap().families, 3);
        let _ = fs::remove_dir_all(&dir);

        let merging = temp_fixture("family-count-merging");
        fixture_source(
            &merging,
            "router.rs",
            "fn build() -> Router {\n    Router::new().merge(crate::live::live_routes())\n}\n",
        );
        fixture_source(
            &merging,
            "live.rs",
            "pub(crate) fn live_routes() -> Router {\n    Router::new().route(\"/live\", get(l))\n}\n",
        );
        assert_eq!(host_scan(&merging).unwrap().families, 1);
        let _ = fs::remove_dir_all(&merging);

        let empty = temp_fixture("family-count-empty");
        fixture_source(
            &empty,
            "router.rs",
            "fn build() -> Router {\n    Router::new().merge(crate::live::live_routes())\n}\n",
        );
        assert_eq!(host_scan(&empty).unwrap().families, 0);
        let _ = fs::remove_dir_all(&empty);
    }

    #[test]
    fn a_merged_family_is_counted_once_and_never_reported() {
        let dir = temp_fixture("merged-family");
        fixture_source(
            &dir,
            "router.rs",
            "fn build() -> Router {\n    Router::new()\n        .route(\"/a\", get(a))\n\
             \x20       .merge(crate::dead::dead_routes())\n}\n",
        );
        fixture_source(
            &dir,
            "dead.rs",
            "pub(crate) fn dead_routes() -> Router {\n    Router::new().route(\"/dead\", get(d))\n}\n",
        );

        let scan = host_scan(&dir).unwrap();
        assert!(scan.unmerged.is_empty(), "a merged family was reported");
        assert_eq!(
            scan.routes,
            ["/a".to_string(), "/dead".to_string()]
                .into_iter()
                .collect::<BTreeSet<String>>()
        );
        assert_eq!(
            scan.routes,
            literal_routes(&dir),
            "a path was counted twice"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_family_merged_inside_a_mounted_one_is_mounted() {
        let dir = temp_fixture("nested-family");
        fixture_source(
            &dir,
            "router.rs",
            "fn build() -> Router {\n    Router::new().merge(crate::outer::outer_routes())\n}\n",
        );
        fixture_source(
            &dir,
            "outer.rs",
            "pub(crate) fn outer_routes() -> Router {\n    Router::new()\n        \
             .route(\"/outer\", get(o))\n        .merge(crate::inner::inner_routes())\n}\n",
        );
        fixture_source(
            &dir,
            "inner.rs",
            "pub(crate) fn inner_routes() -> Router {\n    Router::new().route(\"/inner\", get(i))\n}\n",
        );

        let scan = host_scan(&dir).unwrap();
        assert!(scan.unmerged.is_empty(), "{:?}", names(&scan.unmerged));
        assert!(
            scan.routes.contains("/inner"),
            "a two-hop merge was missed: {:?}",
            scan.routes
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_family_merged_only_inside_an_unmounted_one_is_unmounted() {
        let dir = temp_fixture("nested-dead");
        fixture_source(
            &dir,
            "router.rs",
            "fn build() -> Router {\n    Router::new().route(\"/a\", get(a))\n}\n",
        );
        fixture_source(
            &dir,
            "outer.rs",
            "pub(crate) fn outer_routes() -> Router {\n    Router::new()\n        \
             .route(\"/outer\", get(o))\n        .merge(crate::inner::inner_routes())\n}\n",
        );
        fixture_source(
            &dir,
            "inner.rs",
            "pub(crate) fn inner_routes() -> Router {\n    Router::new().route(\"/inner\", get(i))\n}\n",
        );

        let scan = host_scan(&dir).unwrap();
        assert_eq!(names(&scan.unmerged), vec!["inner_routes", "outer_routes"]);
        assert!(!scan.routes.contains("/inner"));
        assert!(!scan.routes.contains("/outer"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_merge_reached_through_a_helper_body_is_mounted() {
        // The `machine_routes` → `machine_mux` shape: the helper declares no
        // route itself, so only a walk through non-declaring bodies mounts it.
        let dir = temp_fixture("helper-hop");
        fixture_source(
            &dir,
            "router.rs",
            "fn build() -> Router {\n    Router::new().merge(crate::outer::outer_routes())\n}\n",
        );
        fixture_source(
            &dir,
            "outer.rs",
            "pub(crate) fn outer_routes() -> Router {\n    Router::new()\n        \
             .route(\"/outer\", get(o))\n        .merge(mux())\n}\n\n\
             fn mux() -> Router {\n    Router::new().merge(crate::inner::inner_routes())\n}\n",
        );
        fixture_source(
            &dir,
            "inner.rs",
            "pub(crate) fn inner_routes() -> Router {\n    Router::new().route(\"/inner\", get(i))\n}\n",
        );

        let scan = host_scan(&dir).unwrap();
        assert!(scan.unmerged.is_empty(), "{:?}", names(&scan.unmerged));
        assert!(scan.routes.contains("/inner"), "{:?}", scan.routes);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_builder_without_a_route_literal_is_not_a_family() {
        let dir = temp_fixture("mux-only");
        fixture_source(
            &dir,
            "router.rs",
            "fn build() -> Router {\n    Router::new().merge(crate::mux::mux_router())\n}\n",
        );
        fixture_source(
            &dir,
            "mux.rs",
            "pub(crate) fn mux_router() -> Router {\n    Router::new().fallback(none)\n}\n",
        );

        let scan = host_scan(&dir).unwrap();
        assert!(
            scan.unmerged.is_empty(),
            "a route-less helper was judged a family: {:?}",
            names(&scan.unmerged)
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_plain_function_holding_route_text_is_not_a_family() {
        // A `fn` whose return type names no `Router` cannot be merged as a
        // family, whatever `.route(` text its body carries.
        let dir = temp_fixture("plain-fn");
        fixture_source(
            &dir,
            "router.rs",
            "fn build() -> Router {\n    Router::new().route(\"/a\", get(a))\n}\n",
        );
        fixture_source(
            &dir,
            "notes.rs",
            "pub(crate) fn census_note() -> Vec<String> {\n    Vec::new()\n}\n",
        );

        let scan = host_scan(&dir).unwrap();
        assert!(
            scan.unmerged.is_empty(),
            "a non-router function was judged a family: {:?}",
            names(&scan.unmerged)
        );
        assert_eq!(scan.routes, literal_routes(&dir));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_exclusions_stay_invisible_to_the_merge_walk() {
        // A test sidecar, an inline test module and a comment each hide the same
        // family the inventory already hides; none of them may mount it either.
        let dir = temp_fixture("exclusions");
        fixture_source(
            &dir,
            "router.rs",
            "fn build() -> Router {\n    Router::new().route(\"/a\", get(a))\n}\n\n\
             #[cfg(test)]\nmod tests {\n    use super::*;\n}\n",
        );
        fixture_source(
            &dir,
            "ghost.rs",
            "// mounted: crate::ghost::ghost_routes()\n\npub(crate) fn ghost_routes() -> Router \
             {\n    Router::new().route(\"/ghost\", get(g))\n}\n\n#[cfg(test)]\nmod hidden {\n    \
             fn test_only() -> Router {\n        Router::new().route(\"/test-only\", get(t))\n  \
             }\n}\n",
        );
        fixture_source(
            &dir,
            "side_tests.rs",
            "pub(crate) fn sidecar_routes() -> Router {\n    \
             Router::new().route(\"/sidecar\", get(s))\n}\n",
        );

        let scan = host_scan(&dir).unwrap();
        assert_eq!(
            names(&scan.unmerged),
            vec!["ghost_routes"],
            "a comment mounted a family, or a test sidecar was read as production"
        );
        assert!(!scan.routes.contains("/ghost"), "{:?}", scan.routes);
        assert!(!scan.routes.contains("/test-only"), "{:?}", scan.routes);
        assert!(!scan.routes.contains("/sidecar"), "{:?}", scan.routes);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_merged_catch_all_stays_out_of_the_inventory() {
        // The reachability step may not resurrect what `scan_host` excluded.
        let dir = temp_fixture("catch-all-merged");
        fixture_source(
            &dir,
            "router.rs",
            "fn build() -> Router {\n    Router::new().merge(crate::mux::mux_routes())\n}\n",
        );
        fixture_source(
            &dir,
            "mux.rs",
            "pub(crate) fn mux_routes() -> Router {\n    Router::new()\n        \
             .route(\"/rt/{id}/{*rest}\", any(rt))\n        .route(\"/named\", get(n))\n}\n",
        );

        let scan = host_scan(&dir).unwrap();
        assert!(scan.unmerged.is_empty(), "{:?}", names(&scan.unmerged));
        assert_eq!(
            scan.routes,
            ["/named".to_string()].into_iter().collect::<BTreeSet<_>>()
        );
        assert_eq!(scan.routes, literal_routes(&dir));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tree_without_a_composition_root_is_a_typed_scan_failure() {
        let dir = temp_fixture("no-root");
        fixture_source(
            &dir,
            "dead.rs",
            "pub(crate) fn dead_routes() -> Router {\n    Router::new().route(\"/dead\", get(d))\n}\n",
        );

        assert_eq!(host_scan(&dir).err(), Some(ScanError::MissingRoot));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unmerged_family_of_only_catch_all_mounts_is_still_reported() {
        // Its paths never reach the inventory, so a reading keyed on paths
        // alone would let the family pass unseen.
        let dir = temp_fixture("catch-all-unmerged");
        fixture_source(
            &dir,
            "router.rs",
            "fn build() -> Router {\n    Router::new().route(\"/a\", get(a))\n}\n",
        );
        fixture_source(
            &dir,
            "mux.rs",
            "pub(crate) fn mux_routes() -> Router {\n    Router::new()\n        \
             .route(\"/rt/{id}/{*rest}\", any(rt))\n        .route(\"/host/settings/{*rest}\", any(s))\n}\n",
        );

        let scan = host_scan(&dir).unwrap();
        assert_eq!(names(&scan.unmerged), vec!["mux_routes"]);
        assert_eq!(scan.unmerged[0].literals, 2);
        assert!(
            scan.unmerged[0].routes.is_empty(),
            "a catch-all mount entered the inventory: {:?}",
            scan.unmerged[0].routes
        );
        assert!(
            !scan.routes.contains("/rt/:param"),
            "an unmerged family still counted: {:?}",
            scan.routes
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_real_tree_merges_every_family_it_declares() {
        // The rule may not land red on the tree that ships it, and it may not
        // move one reading: the same inventory, computed both ways.
        let root = repo_root();
        let scan = host_scan(&root).expect("the kernel carries its composition root");
        assert!(
            scan.families > 0,
            "the detector fired on no source, so the two readings agree by seeing nothing"
        );
        assert!(
            scan.unmerged.is_empty(),
            "unmerged route families: {:?}",
            names(&scan.unmerged)
        );
        assert_eq!(
            scan.routes,
            literal_routes(&root),
            "the merge walk changed the host inventory"
        );
    }

    fn names(unmerged: &[Unmerged]) -> Vec<&str> {
        unmerged
            .iter()
            .map(|gap| gap.function.as_str())
            .collect::<Vec<_>>()
    }
}
