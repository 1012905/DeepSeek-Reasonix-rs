//! Controller-port parity gate (audit B4).
//!
//! Replaces the retired `go/types` frontend-parity matrix. Host registrations
//! are extracted from the `.route("...")` calls in `core/crates/serve/src`; the ports
//! the desktop shell actually calls are extracted from path literals in
//! `gui/desktop-tauri/src/port`. The gate reports host routes no frontend module
//! drives (host minus frontend). The recorded baseline only shrinks: a newly
//! undriven host route fails the gate; a baseline entry the frontend now drives
//! is reported as reclaimable slack.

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

/// Frontend calls: path literals in non-test, non-mock port modules.
pub fn frontend_routes(root: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    scan_frontend(&root.join(FRONTEND_DIR), &mut out);
    out
}

fn scan_frontend(dir: &Path, out: &mut BTreeSet<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            scan_frontend(&path, out);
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
        for lit in string_literals(&body) {
            let route = canonical(&lit);
            if route != "/" && route.starts_with('/') {
                out.insert(route);
            }
        }
    }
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

fn load_baseline(root: &Path) -> BTreeSet<String> {
    let Ok(text) = fs::read_to_string(root.join(BASELINE)) else {
        return BTreeSet::new();
    };
    let Some(at) = text.find("\"undriven\"") else {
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

pub fn run(_args: &[String]) -> ExitCode {
    let root = repo_root();
    let host = host_routes(&root);
    let frontend = frontend_routes(&root);
    let current = undriven(&host, &frontend);
    let baseline = load_baseline(&root);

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

    if !fresh.is_empty() {
        for route in &fresh {
            eprintln!("xtask ports: host route {route} is not driven by the frontend");
        }
        eprintln!(
            "xtask ports: FAILED ({} newly undriven route(s)); wire a caller or record the \
             route in {BASELINE}",
            fresh.len()
        );
        return ExitCode::FAILURE;
    }

    let driven = host.len() - current.len();
    println!(
        "xtask ports: OK ({} host routes, {} driven, {} baselined undriven)",
        host.len(),
        driven,
        baseline.len()
    );
    if !slack.is_empty() {
        println!("  reclaimable: {}", slack.join(", "));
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
}
