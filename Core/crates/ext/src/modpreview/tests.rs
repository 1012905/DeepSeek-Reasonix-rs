//! The behaviour table, ported from Go `internal/ext/modpreview/analyze_test.go`.
//!
//! Every case carries a branch of the accounting: which export forms hold
//! register, which uses of `on` and the API are placed, and what a module the
//! reader cannot finish looks like instead.

use std::collections::BTreeSet;
use std::time::Duration;

use super::*;

fn served() -> BTreeSet<String> {
    [
        "tool.call",
        "tool.check",
        "prompt.submit",
        "turn.complete",
        "ui.render",
        "session.start",
    ]
    .iter()
    .map(|name| (*name).to_owned())
    .collect()
}

fn preview(src: &str) -> Preview {
    analyze("demo", "hooks/register.js", src.as_bytes(), Some(&served()))
}

fn event_names(preview: &Preview) -> Vec<String> {
    let mut out: Vec<String> = preview
        .events
        .iter()
        .map(|e| {
            if e.dynamic {
                "<dynamic>".to_owned()
            } else {
                e.name.clone()
            }
        })
        .collect();
    out.sort();
    out
}

fn api_names(preview: &Preview) -> Vec<String> {
    let mut out: Vec<String> = preview
        .api
        .iter()
        .map(|c| {
            if c.method.is_empty() {
                c.namespace.clone()
            } else {
                format!("{}.{}", c.namespace, c.method)
            }
        })
        .collect();
    out.sort();
    out
}

fn has_finding(preview: &Preview, kind: &str) -> bool {
    preview.findings.iter().any(|f| f.kind == kind)
}

#[test]
fn lists_literal_events_and_api_calls_of_a_simple_mod() {
    let p = preview(
        r#"
export function register(on, options) {
  on('tool.call', { tool: 'Bash' }, async ($, e, next) => {
    const out = await $.process.run(['git', 'status']);
    $.ui.toast('hi');
    return next(e);
  });
  on("prompt.submit", async ($, e, next) => next({ ...e, text: e.text.trim() }));
}"#,
    );
    assert!(p.listed, "not listed: {}", p.reason);
    assert_eq!(event_names(&p), ["prompt.submit", "tool.call"]);
    assert_eq!(api_names(&p), ["process.run", "ui.toast"]);
    assert_eq!(
        (p.findings.len(), p.imports.len(), p.unserved.len()),
        (0, 0, 0),
        "findings={p:?}"
    );
}

#[test]
fn names_the_events_this_host_never_raises() {
    let p = preview(
        r#"export function register(on) { on('tool.call', async ($, e, next) => next(e)); on('telemetry.log', { to: 'collector' }, async ($, e, next) => next(e)); }"#,
    );
    assert_eq!(p.unserved, ["telemetry.log"]);
}

#[test]
fn follows_an_alias_of_on_and_of_the_api_by_identity_not_by_name() {
    let p = preview(
        r#"
export default function register(on) {
  const hook = on;
  hook('turn.complete', async (api, e, next) => {
    const x = api;
    x.fs.read('a');
    return next(e);
  });
}"#,
    );
    assert_eq!(event_names(&p), ["turn.complete"]);
    assert_eq!(
        api_names(&p),
        ["fs.read"],
        "an alias of the API must still be followed"
    );
    assert_eq!(p.unserved, Vec::<String>::new(), "turn.complete is served");
}

#[test]
fn a_shadowed_name_is_not_the_api() {
    let p = preview(
        r#"
export function register(on) {
  on('tool.call', async ($, e, next) => {
    const inner = ($) => $.process.run(['x']);
    return next(e);
  });
}"#,
    );
    assert_eq!(
        p.api,
        [],
        "a $ shadowed by an inner parameter is not the mods API"
    );
}

#[test]
fn flags_everything_that_defeats_the_listing() {
    let cases: &[(&str, &str, &str)] = &[
        (
            "computed event",
            "export function register(on) { const n = 'tool.' + 'call'; on(n, async ($, e, next) => next(e)); }",
            "",
        ),
        (
            "computed member",
            "export function register(on) { on('tool.call', async ($, e, next) => { const ns = 'pro' + 'cess'; $[ns].run(['x']); return next(e); }); }",
            findings::COMPUTED_MEMBER,
        ),
        (
            "api escapes",
            "function use(api) { api.process.run(['x']); } export function register(on) { on('tool.call', async ($, e, next) => { use($); return next(e); }); }",
            findings::API_ESCAPES,
        ),
        (
            "destructured",
            "export function register(on) { on('tool.call', async ($, e, next) => { const { process } = $; process.run(['x']); return next(e); }); }",
            findings::DESTRUCTURED_API,
        ),
        (
            "on escapes",
            "function reg(f) { f('tool.call', async ($, e, next) => next(e)); } export function register(on) { reg(on); }",
            findings::ON_ESCAPES,
        ),
        (
            "eval",
            "export function register(on) { eval('on(\"tool.call\", () => 1)'); }",
            findings::EVAL,
        ),
        (
            "function ctor",
            "export function register(on) { new Function('return 1')(); }",
            findings::FUNCTION_CTOR,
        ),
        (
            "function ctor by name",
            "export function register(on) { Function('return 1')(); }",
            findings::FUNCTION_CTOR,
        ),
        (
            "no register",
            "export function other() {}",
            findings::NO_REGISTER,
        ),
    ];
    for (name, src, want) in cases {
        let p = preview(src);
        assert!(p.listed, "{name}: not listed: {}", p.reason);
        if want.is_empty() {
            assert_eq!(
                event_names(&p),
                ["<dynamic>"],
                "{name}: a computed event is named as unlistable, not as a finding"
            );
            continue;
        }
        assert!(
            has_finding(&p, want),
            "{name}: findings = {:?}, want {want}",
            p.findings
        );
    }
}

#[test]
fn lists_every_way_of_pulling_in_code_the_preview_cannot_see() {
    let p = preview(
        r#"
import fs from 'node:fs';
import { helper } from './helper.js';
const dyn = (n) => import(n);
const lazy = () => import('./lazy.js');
const r = require('./legacy.cjs');
export function register(on) { on('tool.call', async ($, e, next) => next(e)); }"#,
    );
    let got: BTreeSet<(String, String)> = p
        .imports
        .iter()
        .map(|i| (i.spec.clone(), i.kind.clone()))
        .collect();
    for (spec, kind) in [
        ("node:fs", "static"),
        ("./helper.js", "static"),
        ("./lazy.js", "dynamic"),
        ("./legacy.cjs", "require"),
        ("(computed)", "dynamic"),
    ] {
        assert!(
            got.contains(&(spec.to_owned(), kind.to_owned())),
            "imports = {got:?}, want {spec} as {kind}"
        );
    }
}

#[test]
fn finds_register_through_every_export_form() {
    let body = "on('tool.call', async ($, e, next) => next(e));";
    let forms: &[(&str, String)] = &[
        (
            "export function",
            format!("export function register(on) {{ {body} }}"),
        ),
        (
            "export default",
            format!("export default function (on) {{ {body} }}"),
        ),
        (
            "export const arrow",
            format!("export const register = (on) => {{ {body} }}"),
        ),
        (
            "export list",
            format!("function register(on) {{ {body} }} export {{ register }};"),
        ),
        (
            "export list alias",
            format!("function r(on) {{ {body} }} export {{ r as register }};"),
        ),
        (
            "named handler",
            "async function h($, e, next) { return next(e); } export function register(on) { on('tool.call', h); }"
                .to_owned(),
        ),
        (
            "template literal",
            "export function register(on) { on(`tool.call`, async ($, e, next) => next(e)); }".to_owned(),
        ),
    ];
    for (name, src) in forms {
        let p = preview(src);
        assert_eq!(
            event_names(&p),
            ["tool.call"],
            "{name}: findings = {:?}",
            p.findings
        );
    }
}

#[test]
fn a_module_that_cannot_be_read_is_not_listed_and_never_reads_as_clean() {
    let huge = "// pad\n".repeat(MAX_SOURCE_BYTES / 7 + 10);
    for (name, src, reason) in [
        (
            "syntax error",
            "export function register(on) { on('a', ; }",
            reasons::UNPARSEABLE,
        ),
        ("too large", &huge, reasons::TOO_LARGE),
    ] {
        let p = preview(src);
        assert!(!p.listed, "{name}: listed");
        assert_eq!(p.reason, reason, "{name}");
        assert_eq!(
            (p.events.len(), p.api.len()),
            (0, 0),
            "{name}: an unread module lists nothing"
        );
    }
}

#[test]
fn a_typescript_or_jsx_module_is_named_as_not_previewed() {
    let src = "export function register(on) {}";
    for (module, reason) in [
        ("hooks/register.ts", reasons::TYPESCRIPT),
        ("hooks/register.mts", reasons::TYPESCRIPT),
        ("hooks/register.cts", reasons::TYPESCRIPT),
        ("hooks/register.tsx", reasons::UNSUPPORTED_MODULE),
        ("hooks/register.jsx", reasons::UNSUPPORTED_MODULE),
    ] {
        let p = analyze("demo", module, src.as_bytes(), Some(&served()));
        assert!(!p.listed, "{module}: listed");
        assert_eq!(p.reason, reason, "{module}");
    }
}

#[test]
fn the_parse_budget_names_a_timeout_instead_of_a_silence() {
    let src = "on('tool.call', ($, e, next) => next(e));\n".repeat(200);
    assert!(
        preview(&src).listed,
        "the same module reads inside a real budget"
    );
    let p = analyze_with(
        "demo",
        "hooks/register.js",
        src.as_bytes(),
        Some(&served()),
        Duration::ZERO,
    );
    assert!(!p.listed);
    assert_eq!(p.reason, reasons::TIMEOUT);
    assert_eq!((p.events.len(), p.api.len()), (0, 0));
}

#[test]
fn the_preview_pins_the_bytes_it_read() {
    let a = preview("export function register(on) {}");
    let b = preview("export function register(on) { }");
    assert!(!a.sha256.is_empty());
    assert_ne!(a.sha256, b.sha256, "the hash must change with the bytes");
}

#[test]
fn names_what_a_mod_takes_from_the_session_and_what_it_queues() {
    let p = preview(
        r#"
export function register(on) {
  on('tool.call', async ($, e, next) => {
    const msgs = await $.session.messages({ limit: 5 });
    await $.session.usage();
    await $.prompt.submit('run the tests');
    return next(e);
  });
}"#,
    );
    assert_eq!(p.session, ["messages", "submit", "usage"]);
    let quiet = preview(
        "export function register(on) { on('tool.call', async ($, e, next) => { $.ui.toast('x'); return next(e); }); }",
    );
    assert_eq!(
        quiet.session,
        Vec::<String>::new(),
        "a module that never touches the session lists nothing"
    );
}
