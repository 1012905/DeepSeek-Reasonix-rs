//! `catalogs reindex history|usage` execution (Go
//! `internal/frontend/cli/catalogs.go`, `catalogs_history.go`,
//! `catalogs_usage.go`).
//!
//! Each catalog rebuild replaces only its disposable projection; the
//! authoritative session transcripts and daily stats JSONL stay untouched. The
//! status the rebuild publishes is printed compact by default and indented
//! under `--json`, as the reference does.

use reasonix_config::{RootEnv, RootId};
use reasonix_session::paths;
use reasonix_state::{historycatalog, usagecatalog};

use crate::flags::ParsedFlags;

/// Runs one catalog rebuild against the process roots.
pub fn execute(catalog: &str, flags: &ParsedFlags) -> (String, String, i32) {
    execute_with(catalog, flags, &RootEnv::process())
}

/// Runs one catalog rebuild against the supplied roots; tests inject an
/// isolated home/state/cache instead of reading the process environment.
pub fn execute_with(
    catalog: &str,
    flags: &ParsedFlags,
    binding: &RootEnv,
) -> (String, String, i32) {
    match catalog {
        "history" => history(flags, binding),
        "usage" => usage(flags, binding),
        other => (String::new(), format!("unknown catalog: {other}\n"), 2),
    }
}

fn history(flags: &ParsedFlags, binding: &RootEnv) -> (String, String, i32) {
    let cache = binding.dir(RootId::Cache).to_string_lossy().into_owned();
    let roots = history_roots(flags, binding);
    let options = historycatalog::Options {
        path: historycatalog::default_path(&cache),
        ..historycatalog::Options::default()
    };
    match historycatalog::rebuild(&options, &roots) {
        Ok(status) => print_history(&status, flags.bool("json")),
        Err(err) => (String::new(), format!("error: {err}\n"), 1),
    }
}

/// Explicit `--dir` values index just those folders; otherwise the install's
/// session stores, their subagent stores, and the archive are indexed.
fn history_roots(flags: &ParsedFlags, binding: &RootEnv) -> Vec<historycatalog::Root> {
    let explicit = flags.values("dir");
    if !explicit.is_empty() {
        return explicit
            .iter()
            .map(|dir| historycatalog::Root {
                path: paths::clean(dir),
                source: "global".to_owned(),
                scope: "global".to_owned(),
                ..historycatalog::Root::default()
            })
            .collect();
    }
    let home = binding.dir(RootId::Home);
    let state = binding.dir(RootId::State);
    let mut roots = Vec::new();
    for target in paths::default_session_catalog_targets(&home, &state) {
        let scope = target.scope.as_str().to_owned();
        let path = target.path.to_string_lossy().into_owned();
        roots.push(historycatalog::Root {
            path: path.clone(),
            source: scope.clone(),
            scope: scope.clone(),
            workspace_root: target.workspace_root.clone(),
            ..historycatalog::Root::default()
        });
        roots.push(historycatalog::Root {
            path: format!("{path}{}subagents", std::path::MAIN_SEPARATOR),
            source: scope.clone(),
            scope,
            workspace_root: target.workspace_root,
            subagents: true,
            ..historycatalog::Root::default()
        });
    }
    roots.push(historycatalog::Root {
        path: state.join("archive").to_string_lossy().into_owned(),
        source: "archive".to_owned(),
        scope: "global".to_owned(),
        archive: true,
        ..historycatalog::Root::default()
    });
    roots
}

fn usage(flags: &ParsedFlags, binding: &RootEnv) -> (String, String, i32) {
    let cache = binding.dir(RootId::Cache).to_string_lossy().into_owned();
    let stats = binding
        .dir(RootId::State)
        .join("stats")
        .to_string_lossy()
        .into_owned();
    let options = usagecatalog::Options {
        cache_dir: cache,
        ..usagecatalog::Options::default()
    };
    match usagecatalog::rebuild(&options, &stats) {
        Ok(status) => print_usage(&status, flags.bool("json")),
        Err(err) => (String::new(), format!("error: {err}\n"), 1),
    }
}

fn print_history(status: &historycatalog::Status, json: bool) -> (String, String, i32) {
    let rendered = if json {
        serde_json::to_string_pretty(status)
    } else {
        serde_json::to_string(status)
    };
    match rendered {
        Ok(text) => (format!("{text}\n"), String::new(), 0),
        Err(err) => (String::new(), format!("{err}\n"), 1),
    }
}

fn print_usage(status: &usagecatalog::Status, json: bool) -> (String, String, i32) {
    let rendered = if json {
        serde_json::to_string_pretty(status)
    } else {
        serde_json::to_string(status)
    };
    match rendered {
        Ok(text) => (format!("{text}\n"), String::new(), 0),
        Err(err) => (String::new(), format!("{err}\n"), 1),
    }
}
