//! Controller-port parity gate (audit B4).
//!
//! Replaces the retired `go/types` frontend-parity matrix. Host registrations
//! are extracted from the `.route("...")` calls in `core/crates/serve/src`; the ports
//! the desktop shell actually calls are extracted from path literals in
//! `gui/desktop-tauri/src/port`. The gate compares both directions: host
//! routes no frontend module drives (host minus frontend), and shell call
//! sites the kernel never mounts (frontend calls minus host). Each direction
//! has its own array in the recorded baseline and each only shrinks: a newly
//! undriven host route or a newly unmounted shell port fails the gate; a
//! baseline entry the tree no longer reproduces is reported as reclaimable
//! slack.
//!
//! The reverse direction needs a narrower frontend rule than the forward one.
//! A subtractend tolerates noise, a minuend turns noise into failures, so the
//! reverse side counts only HTTP call sites — a path in the first argument of
//! `SsePort`/`SseHub`'s own verbs, or of a raw `fetch` — not every literal in a
//! port module. Raw `fetch` belongs there: the hub's bootstrap paths skip the
//! verb helpers, and `/studio/update-mode` was driven that way when #400 mounted
//! the route the shell had been calling since porting.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use crate::manifest::repo_root;

const HOST_DIR: &str = "core/crates/serve/src";
const FRONTEND_DIR: &str = "gui/desktop-tauri/src/port";
const BASELINE: &str = "xtask/port-parity-baseline.json";

/// Strip a literal query string from an already interpolation-cleaned segment.
fn strip_query(cleaned: &str) -> &str {
    cleaned.split('?').next().unwrap_or(cleaned)
}

/// Remove `${...}` interpolation from a path segment, leaving the literal
/// parts that surrounded it.
fn clean_segment(seg: &str) -> String {
    let mut out = String::new();
    let mut rest = seg;
    while let Some(open) = rest.find("${") {
        out.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        let Some(close) = after.find('}') else { break };
        rest = &after[close + 1..];
    }
    out.push_str(rest);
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
        let is_param = seg.starts_with('{')
            || seg.starts_with("${")
            || seg.starts_with('$')
            || seg.contains('.')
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

/// Host registrations: `.route("...")` literals in production serve sources.
/// Test sidecars (`*_tests.rs`) and inline `#[cfg(test)]` modules are stripped,
/// mirroring the serve route-census scanner.
pub fn host_routes(root: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    scan_host(&root.join(HOST_DIR), &mut out);
    out
}

fn scan_host(dir: &Path, out: &mut BTreeSet<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            scan_host(&path, out);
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
        let production = match body.find("#[cfg(test)]") {
            Some(at) => &body[..at],
            None => &body[..],
        };
        let production: String = production
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut from = 0;
        while let Some(call) = production[from..].find(".route(") {
            let at = from + call;
            let after = &production[at + ".route(".len()..];
            if let Some(quote) = after.find('"') {
                let lit: String = after[quote + 1..]
                    .chars()
                    .take_while(|&c| c != '"')
                    .collect();
                let route = canonical(&lit);
                // A `{*rest}` tail answers a subtree, not one port, so no
                // frontend module calls it by name.
                if !route.is_empty() && !is_catch_all(&route) && !lit.contains("{*") {
                    out.insert(route);
                }
            }
            from = at + ".route(".len();
        }
    }
}

/// Frontend calls: path literals in non-test, non-mock port modules. One half
/// of the forward direction's subtractend, whose noise only ever hides a gap.
pub fn frontend_routes(root: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    scan_frontend(&root.join(FRONTEND_DIR), &mut out);
    out
}

/// The same tree read as call sites: paths passed to a port verb, the shape
/// the shell uses to address the kernel. The reverse direction's minuend,
/// where a bare literal (`"utf-8"`, a slashed sentence) reads as a phantom port.
pub fn frontend_ports(root: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    scan_frontend_calls(&root.join(FRONTEND_DIR), &mut out);
    out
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

/// Bases the shell composes and the kernel answers with catch-all mounts
/// `scan_host` skips: a path spelled onto one reaches a dispatcher, not a
/// named port, so neither direction judges such a spelling by name.
fn is_base_spelling(route: &str) -> bool {
    route == "/rt"
        || route.starts_with("/rt/")
        || route == "/host/settings"
        || route.starts_with("/host/settings/")
}

fn scan_frontend_calls(dir: &Path, out: &mut BTreeSet<String>) {
    for_each_port_module(dir, &mut |_, body| {
        for arg in verb_call_args(body)
            .into_iter()
            .chain(fetch_call_args(body))
        {
            let expr: Vec<char> = arg.chars().collect();
            let mut raws = Vec::new();
            path_candidates(&expr, &mut raws);
            for raw in raws {
                let route = canonical(&raw);
                if route != "/" && route.starts_with('/') && !is_base_spelling(&route) {
                    out.insert(route);
                }
            }
        }
    });
}

/// The first-argument text of every `this.<verb>(...)` call site in a body.
fn verb_call_args(body: &str) -> Vec<String> {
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
        out.push(first_arg(&chars[k + 1..close]));
        i = j;
    }
    out
}

/// The first-argument text of every global `fetch(...)` call site. The hub's own
/// bootstrap paths (`hub.ts`, `sse_network.ts`, `sse.ts`) reach the loopback
/// without an `SseHttp` verb, so a route driven only that way is invisible to
/// `verb_call_args` — which is how `/studio/update-mode` stayed unmounted.
/// A receiver-qualified `.fetch(` is another object's transport, not the global.
fn fetch_call_args(body: &str) -> Vec<String> {
    let chars: Vec<char> = body.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 5 < chars.len() {
        let prev = if i == 0 { ' ' } else { chars[i - 1] };
        let attached = prev.is_alphanumeric() || prev == '_' || prev == '.';
        if attached || chars[i..i + 5] != ['f', 'e', 't', 'c', 'h'] {
            i += 1;
            continue;
        }
        let open = skip_ws(&chars, i + 5);
        if chars.get(open) != Some(&'(') {
            i += 5;
            continue;
        }
        let Some(close) = match_paren(&chars, open) else {
            i = open;
            continue;
        };
        out.push(first_arg(&chars[open + 1..close]));
        i = close;
    }
    out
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
fn end_of_literal(chars: &[char], open: usize) -> usize {
    let quote = chars[open];
    let mut p = open + 1;
    while p < chars.len() {
        if chars[p] == '\\' {
            p += 2;
            continue;
        }
        if chars[p] == quote {
            return p;
        }
        p += 1;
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

/// Split on `sep` only where nesting and literals make it a top-level operator.
fn split_top(chars: &[char], sep: char) -> Vec<Vec<char>> {
    let mut parts: Vec<Vec<char>> = Vec::new();
    let mut cur: Vec<char> = Vec::new();
    let mut depth = [0isize; 3];
    let mut p = 0;
    while p < chars.len() {
        let c = chars[p];
        if c == '"' || c == '\'' || c == '`' {
            let end = end_of_literal(chars, p).min(chars.len() - 1);
            cur.extend(chars[p..=end].iter());
            p = end + 1;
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
            parts.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
        p += 1;
    }
    parts.push(cur);
    parts
}

/// Raw path spellings an argument expression can produce at run time.
fn path_candidates(expr: &[char], out: &mut Vec<String>) {
    let ternary = split_top(expr, '?');
    if ternary.len() > 1 {
        for branch in &ternary[1..] {
            for part in split_top(branch, ':') {
                path_candidates(&part, out);
            }
        }
        return;
    }
    let mut raw = String::new();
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
        match literal_text(&t) {
            Some(text) => {
                // A literal tail glued onto a dynamic piece continues that
                // piece's content, not the path; stop before inventing a
                // segment no request carries (`"/tree" + q + "x=1"`).
                let continues =
                    text.starts_with('/') || text.starts_with('?') || text.starts_with('&');
                if prev_dynamic && !continues {
                    break;
                }
                raw.push_str(&text);
                saw_literal = true;
                prev_dynamic = false;
            }
            // A dynamic piece still addresses the route by its literal parts,
            // so `/items/` + id names `/items/:param`, not `/items` alone.
            None => {
                raw.push_str("${x}");
                prev_dynamic = true;
            }
        }
    }
    if saw_literal {
        out.push(raw);
    }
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

/// `--update` records what the tree says now; entries the tree no longer
/// reproduces are dropped, and adding one needs `--allow-widen`, the same split
/// `xtask lint` uses so a ratchet cannot quietly grow.
pub fn run(args: &[String]) -> ExitCode {
    let root = repo_root();
    let host = host_routes(&root);
    let ports = frontend_ports(&root);
    let driven = driven_routes(&root);
    let current = undriven(&host, &driven);
    let baseline = load_baseline(&root, "undriven");
    let absent = unmounted(&host, &ports);
    let absent_baseline = load_baseline(&root, "unmounted");

    if args.iter().any(|a| a == "--update") {
        let widen = args.iter().any(|a| a == "--allow-widen");
        let added: Vec<&str> = current
            .iter()
            .copied()
            .filter(|r| !baseline.contains(*r))
            .chain(
                absent
                    .iter()
                    .copied()
                    .filter(|p| !absent_baseline.contains(*p)),
            )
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
        let mut absent_list: Vec<&str> = absent.iter().copied().collect();
        absent_list.sort_unstable();
        let text = replace_array(&text, "undriven", &fresh);
        let text = replace_array(&text, "unmounted", &absent_list);
        if !baseline_shape_ok(&text) {
            eprintln!("xtask ports: refusing to write {BASELINE}: the document is not JSON");
            return ExitCode::from(2);
        }
        if fs::write(root.join(BASELINE), text).is_err() {
            eprintln!("xtask ports: {}: not writable", BASELINE);
            return ExitCode::from(2);
        }
        println!(
            "xtask ports: recorded {} undriven, {} unmounted",
            fresh.len(),
            absent_list.len()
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
    let slack: Vec<&str> = baseline
        .iter()
        .filter(|route| !current.contains(route.as_str()))
        .map(String::as_str)
        .collect();
    let fresh_absent: Vec<&str> = absent
        .iter()
        .copied()
        .filter(|port| !absent_baseline.contains(*port))
        .collect();
    let slack_absent: Vec<&str> = absent_baseline
        .iter()
        .filter(|port| !absent.contains(port.as_str()))
        .map(String::as_str)
        .collect();

    if !fresh.is_empty() {
        for route in &fresh {
            eprintln!("xtask ports: host route {route} is not driven by the frontend");
        }
    }
    if !fresh_absent.is_empty() {
        for port in &fresh_absent {
            eprintln!("xtask ports: shell port {port} is not mounted by the kernel");
        }
    }
    if !fresh.is_empty() || !fresh_absent.is_empty() {
        eprintln!(
            "xtask ports: FAILED ({} of {} host routes newly undriven, {} of {} shell ports \
             newly unmounted); wire a caller or mount the route, or record the gap in {BASELINE}",
            fresh.len(),
            host.len(),
            fresh_absent.len(),
            ports.len()
        );
        return ExitCode::FAILURE;
    }

    let driven = host.len() - current.len();
    let mounted = ports.len() - absent.len();
    println!(
        "xtask ports: OK ({} host routes, {} driven, {} baselined undriven; {} shell ports, \
         {} mounted, {} baselined unmounted)",
        host.len(),
        driven,
        baseline.len(),
        ports.len(),
        mounted,
        absent_baseline.len()
    );
    if !slack.is_empty() {
        println!("  reclaimable undriven: {}", slack.join(", "));
    }
    if !slack_absent.is_empty() {
        println!("  reclaimable unmounted: {}", slack_absent.join(", "));
    }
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

    #[test]
    fn the_object_literal_generic_surface_reads_as_unmounted() {
        // The blind spot these tests close was on the side the gate reports, so
        // the call sites that went dark must now appear as gaps, not vanish.
        let root = repo_root();
        let host = host_routes(&root);
        let ports = frontend_ports(&root);
        for path in ["/tree/sessions/move-to", "/tree/sessions/auto-name"] {
            assert!(ports.contains(path), "the shell's call is not read: {path}");
            assert!(
                unmounted(&host, &ports).contains(path),
                "{path} is reported as covered"
            );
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

    fn temp_fixture(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("xtask-ports-{tag}-{}", std::process::id()))
    }
}
