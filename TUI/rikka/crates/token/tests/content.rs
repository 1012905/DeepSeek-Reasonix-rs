use tui_token::{Content, classify, estimate, estimate_as};

const PROSE: &str = "The quick brown fox jumps over the lazy dog. This is a short paragraph with ordinary punctuation.";

const RUST: &str = "// compute the answer\nfn main() {\n    let answer = 42;\n    println!(\"answer = {answer}\");\n}\n";

const PYTHON: &str = "def greet(name: str) -> str:\n    message = f\"hello, {name}\"\n    # return the greeting\n    return message\n";

const JSON_MIN: &str =
    r#"{"id":12345,"name":"agent-tui","tags":["rust","cli",null],"active":true}"#;

const JSON_PRETTY: &str = "{\n  \"id\": 12345,\n  \"name\": \"agent-tui\",\n  \"tags\": [\n    \"rust\",\n    \"cli\",\n    null\n  ],\n  \"active\": true\n}";

const LOG: &str = "2026-12-10T19:59:31.284Z INFO session=abc123 path=/usr/local/bin/tool bytes=18432\n2026-12-10T19:59:32.102Z WARN retry=2 delay_ms=250\n";

const MARKDOWN: &str = "# Token estimation\n\nA paragraph with `inline code` and a [link](https://example.com/docs).\n\n- first item\n- second item\n\n```rust\nfn main() {\n    let x = 1;\n}\n```\n";

const DIFF: &str = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,4 @@\n fn main() {\n-    let x = 1;\n+    let x = 2;\n+    let y = 3;\n }\n";

#[test]
fn identifies_content_shapes() {
    assert_eq!(classify(PROSE), Content::Prose);
    assert_eq!(classify(RUST), Content::Code);
    assert_eq!(classify(PYTHON), Content::Code);
    assert_eq!(classify(JSON_MIN), Content::Json);
    assert_eq!(classify(JSON_PRETTY), Content::Json);
    assert_eq!(classify(LOG), Content::Log);
    assert_eq!(classify(MARKDOWN), Content::Markdown);
    assert_eq!(classify(DIFF), Content::Diff);
    assert_eq!(classify(" \n\t "), Content::Prose);
    assert_eq!(classify("# Title\n\nA paragraph."), Content::Markdown);
    assert_eq!(classify("def foo():\n    return 1\n"), Content::Code);
    assert_eq!(classify("# note\nprint(1)\nprint(2)\n"), Content::Code);
}

#[test]
fn automatic_dispatch_matches_explicit_rule() {
    for (text, content) in [
        (PROSE, Content::Prose),
        (RUST, Content::Code),
        (PYTHON, Content::Code),
        (JSON_MIN, Content::Json),
        (JSON_PRETTY, Content::Json),
        (LOG, Content::Log),
        (MARKDOWN, Content::Markdown),
        (DIFF, Content::Diff),
    ] {
        assert_eq!(classify(text), content);
        assert_eq!(estimate(text), estimate_as(text, content));
    }
}

#[test]
fn prose_estimates_are_stable() {
    let tokens = estimate_as(PROSE, Content::Prose);
    assert!((15..=28).contains(&tokens), "{tokens}");
}

#[test]
fn code_rule_handles_comments_strings_and_identifiers() {
    for text in [RUST, PYTHON] {
        let tokens = estimate_as(text, Content::Code);
        assert!((18..=36).contains(&tokens), "{tokens}");
        assert!(tokens >= estimate_as(text, Content::Prose));
    }
    assert!(estimate_as(RUST, Content::Code) < estimate_as(RUST, Content::Diff));

    let borrow = "/* block comment */\nfn borrow<'a>(value: &'a str) -> &'a str {\n    value\n}\n";
    assert_eq!(classify(borrow), Content::Code);
    assert!((15..=35).contains(&estimate_as(borrow, Content::Code)));
}

#[test]
fn json_rule_handles_minified_and_pretty_objects() {
    let minified = estimate_as(JSON_MIN, Content::Json);
    let pretty = estimate_as(JSON_PRETTY, Content::Json);
    assert!((26..=48).contains(&minified), "{minified}");
    assert!((32..=60).contains(&pretty), "{pretty}");
    assert!(minified < pretty);
    assert!(minified >= estimate_as(JSON_MIN, Content::Prose));

    let escaped = r#"{"message":"line\nnext\u0041"}"#;
    assert_eq!(classify(escaped), Content::Json);
    assert!(estimate_as(escaped, Content::Json) > 0);
}

#[test]
fn json_rule_falls_back_on_malformed_input() {
    let broken = r#"{"a": [1, 2"#;
    assert_eq!(
        estimate_as(broken, Content::Json),
        estimate_as(broken, Content::Prose)
    );
    assert!(estimate_as("{".repeat(200).as_str(), Content::Json) > 0);
}

#[test]
fn log_rule_uses_timestamps_and_levels() {
    let tokens = estimate_as(LOG, Content::Log);
    assert!((38..=75).contains(&tokens), "{tokens}");
    assert!(tokens < estimate_as(LOG, Content::Prose));
}

#[test]
fn markdown_rule_splits_fenced_and_inline_code() {
    let tokens = estimate_as(MARKDOWN, Content::Markdown);
    assert!((38..=75).contains(&tokens), "{tokens}");
    assert!(estimate_as("```\nfn main() {}\n```", Content::Markdown) > 0);
    assert_eq!(
        classify("| a | b |\n|---|---|\n| 1 | 2 |\n"),
        Content::Markdown
    );
    assert!(estimate_as("| a | b |\n|---|---|\n| 1 | 2 |\n", Content::Markdown) > 0);
}

#[test]
fn diff_rule_counts_headers_hunks_and_markers() {
    let tokens = estimate_as(DIFF, Content::Diff);
    assert!((55..=110).contains(&tokens), "{tokens}");
    assert!(estimate_as("@@\n+x\n-y\n", Content::Diff) > 0);
}

#[test]
fn dense_atoms_use_density_aware_costs() {
    let uuid = estimate("550e8400-e29b-41d4-a716-446655440000");
    assert!((14..=22).contains(&uuid), "{uuid}");

    let base64 = estimate(
        "SGVsbG8sIHRoaXMgaXMgYSBiYXNlNjQgZW5jb2RlZCBzdHJpbmcgZm9yIHRva2VuIGVzdGltYXRpb24=",
    );
    assert!((32..=60).contains(&base64), "{base64}");

    let hex = estimate("9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08");
    assert!((30..=50).contains(&hex), "{hex}");
    let prefixed_hex = estimate("#9f86d081");
    assert!((4..=10).contains(&prefixed_hex), "{prefixed_hex}");

    let url = estimate("https://example.com/api/v1/users?id=123&limit=10");
    assert!((10..=25).contains(&url), "{url}");

    let path = r"C:\Users\rikka\Desktop\Project\agent-tui\crates\token\src\lib.rs";
    let path = estimate(path);
    assert!((15..=35).contains(&path), "{path}");

    let jwt = estimate("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signature123");
    assert!((15..=50).contains(&jwt), "{jwt}");

    let ip = estimate("192.168.1.1");
    assert!((4..=9).contains(&ip), "{ip}");

    let version = estimate("v1.2.3");
    assert!((3..=7).contains(&version), "{version}");

    let scientific = estimate("1.23e-9");
    assert!((2..=6).contains(&scientific), "{scientific}");

    let percent = estimate("%E4%B8%AD");
    assert!((2..=6).contains(&percent), "{percent}");
}

#[test]
fn empty_input_is_zero_for_every_rule() {
    for content in [
        Content::Prose,
        Content::Code,
        Content::Json,
        Content::Log,
        Content::Markdown,
        Content::Diff,
    ] {
        assert_eq!(estimate_as("", content), 0);
        assert_eq!(estimate(""), 0);
    }
}

#[test]
fn malformed_input_never_panics() {
    let inputs = [
        "[".repeat(2_000),
        "{\"a\": \"unterminated".to_owned(),
        "```rust\nfn main() {".to_owned(),
        "@@ nonsense\n+++\n---\n".to_owned(),
        "2026-13-99T99:99:99Z ???".to_owned(),
    ];
    for text in inputs {
        for content in [
            Content::Prose,
            Content::Code,
            Content::Json,
            Content::Log,
            Content::Markdown,
            Content::Diff,
        ] {
            assert!(estimate_as(&text, content) > 0);
        }
    }
}
