//! 词法与语言识别的验收：覆盖完整、颜色落点、边角与预算

use tui_render::{Color, TextSpan, sanitize};

use super::{
    Language, MAX_HIGHLIGHT_BYTES, MAX_HIGHLIGHT_LINES, SpanCursor, from_path, from_tag, spans,
    spans_or, spans_with, split_lines,
};
use crate::theme::Theme;

fn theme() -> Theme {
    Theme::dark()
}

/// 所有 span 拼回去必须等于清洗后的原文，缺一段就会在换行处露出底色
fn covered(spans: &[TextSpan]) -> String {
    spans.iter().map(|span| span.text.as_str()).collect()
}

/// 含 `needle` 的那一段的前景色
fn fg_at(spans: &[TextSpan], needle: &str) -> Option<Color> {
    let text = covered(spans);
    let at = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle} 不在文本里"));
    let mut offset = 0usize;
    for span in spans {
        let end = offset.saturating_add(span.text.len());
        if at < end {
            return span.style.fg;
        }
        offset = end;
    }
    None
}

fn highlighted(text: &str, language: Language) -> Vec<TextSpan> {
    let theme = theme();
    spans(text, language, &theme).unwrap_or_else(|| panic!("{language:?} 应当分词"))
}

fn assert_covers(text: &str, spans: &[TextSpan]) {
    assert_eq!(covered(spans), sanitize(text), "分词必须铺满整段");
    let mut at = 0usize;
    for span in spans {
        assert!(!span.text.is_empty(), "空 span 会拖慢绘制");
        at = at.saturating_add(span.text.len());
    }
    assert_eq!(at, sanitize(text).len());
}

#[test]
fn rust_takes_keyword_type_function_number_string_and_comment() {
    let theme = theme();
    let text = "fn main() {\n    let x: u32 = 0x1f; // 说明\n    println!(\"hi\");\n}\n";
    let spans = highlighted(text, Language::Rust);
    assert_covers(text, &spans);
    assert_eq!(fg_at(&spans, "fn"), Some(theme.syntax_keyword));
    assert_eq!(fg_at(&spans, "main"), Some(theme.syntax_function));
    assert_eq!(fg_at(&spans, "u32"), Some(theme.syntax_type));
    assert_eq!(fg_at(&spans, "0x1f"), Some(theme.syntax_number));
    assert_eq!(fg_at(&spans, "\"hi\""), Some(theme.syntax_string));
    assert_eq!(fg_at(&spans, "说明"), Some(theme.syntax_comment));
}

#[test]
fn python_takes_keyword_function_and_builtin_type() {
    let theme = theme();
    let text = "def greet(name):\n    # 说明\n    value = int(\"1\")\n    return None\n";
    let spans = highlighted(text, Language::Python);
    assert_covers(text, &spans);
    assert_eq!(fg_at(&spans, "def"), Some(theme.syntax_keyword));
    assert_eq!(fg_at(&spans, "greet"), Some(theme.syntax_function));
    assert_eq!(fg_at(&spans, "int"), Some(theme.syntax_type));
    assert_eq!(fg_at(&spans, "None"), Some(theme.syntax_keyword));
    assert_eq!(fg_at(&spans, "说明"), Some(theme.syntax_comment));
}

#[test]
fn javascript_treats_a_template_literal_as_one_string() {
    let theme = theme();
    let text = "const x = `a ${b} c`;\n// 说明\nfunction f(n) { return n + 1; }\n";
    let spans = highlighted(text, Language::JavaScript);
    assert_covers(text, &spans);
    assert_eq!(fg_at(&spans, "const"), Some(theme.syntax_keyword));
    assert_eq!(fg_at(&spans, "`a ${b} c`"), Some(theme.syntax_string));
    assert_eq!(fg_at(&spans, "f("), Some(theme.syntax_function));
    assert_eq!(fg_at(&spans, "1"), Some(theme.syntax_number));
    assert_eq!(fg_at(&spans, "说明"), Some(theme.syntax_comment));
}

#[test]
fn typescript_shares_the_javascript_scanner() {
    let spans = highlighted("const n: number = 1;", Language::TypeScript);
    assert_covers("const n: number = 1;", &spans);
    assert_eq!(fg_at(&spans, "number"), Some(theme().syntax_type));
}

#[test]
fn json_colors_strings_literals_and_numbers() {
    let theme = theme();
    let text = "{\n  \"name\": \"rikka\",\n  \"on\": true,\n  \"value\": null\n}\n";
    let spans = highlighted(text, Language::Json);
    assert_covers(text, &spans);
    assert_eq!(fg_at(&spans, "\"name\""), Some(theme.syntax_string));
    assert_eq!(fg_at(&spans, "true"), Some(theme.syntax_keyword));
    assert_eq!(fg_at(&spans, "null"), Some(theme.syntax_keyword));
}

#[test]
fn toml_colors_the_table_header_and_comments() {
    let theme = theme();
    let text = "[package]\nname = \"rikka-tui\"\n# 说明\n";
    let spans = highlighted(text, Language::Toml);
    assert_covers(text, &spans);
    assert_eq!(fg_at(&spans, "[package]"), Some(theme.syntax_keyword));
    assert_eq!(fg_at(&spans, "\"rikka-tui\""), Some(theme.syntax_string));
    assert_eq!(fg_at(&spans, "说明"), Some(theme.syntax_comment));
}

#[test]
fn yaml_only_reads_a_hash_as_comment_after_a_word_ends() {
    let theme = theme();
    let spans = highlighted("key: true  # 说明\nurl: a#b\n", Language::Yaml);
    assert_eq!(fg_at(&spans, "true"), Some(theme.syntax_keyword));
    assert_eq!(fg_at(&spans, "说明"), Some(theme.syntax_comment));
    // `a#b` 里的 `#` 贴着词，不是注释
    assert_ne!(fg_at(&spans, "b"), Some(theme.syntax_comment));
}

#[test]
fn bash_colors_variables_and_keywords() {
    let theme = theme();
    let text = "#!/usr/bin/env bash\nval=$HOME\nif [ -f \"$HOME/x\" ]; then\n  echo $HOME\nfi\n";
    let spans = highlighted(text, Language::Bash);
    assert_covers(text, &spans);
    assert_eq!(
        fg_at(&spans, "#!/usr/bin/env bash"),
        Some(theme.syntax_comment)
    );
    assert_eq!(fg_at(&spans, "if"), Some(theme.syntax_keyword));
    // 裸变量是类型色；引号里的 `$HOME` 属于字符串，整段一个颜色
    assert_eq!(fg_at(&spans, "$HOME"), Some(theme.syntax_type));
}

#[test]
fn markdown_colors_markers_inline_code_and_links() {
    let theme = theme();
    let text = "# 标题\n\n- 列表 `cargo`\n\n> 引用 [文档](https://example.com)\n\n```\ncode\n```\n";
    let spans = highlighted(text, Language::Markdown);
    assert_covers(text, &spans);
    assert_eq!(fg_at(&spans, "#"), Some(theme.syntax_keyword));
    assert_eq!(fg_at(&spans, "-"), Some(theme.syntax_keyword));
    assert_eq!(fg_at(&spans, "`cargo`"), Some(theme.syntax_string));
    assert_eq!(
        fg_at(&spans, "https://example.com"),
        Some(theme.syntax_string)
    );
    assert_eq!(fg_at(&spans, "```"), Some(theme.syntax_keyword));
}

#[test]
fn an_unterminated_block_comment_swallows_the_rest_without_panicking() {
    let spans = highlighted("/* 开头\n中间\n还是注释", Language::Rust);
    assert_covers("/* 开头\n中间\n还是注释", &spans);
    assert_eq!(fg_at(&spans, "还是注释"), Some(theme().syntax_comment));
}

#[test]
fn rust_raw_strings_and_char_literals_beat_the_lifetime_rule() {
    let theme = theme();
    let raw = "let s = r#\"a \"quoted\" b\"#;";
    let spans = highlighted(raw, Language::Rust);
    assert_covers(raw, &spans);
    assert_eq!(
        fg_at(&spans, "r#\"a \"quoted\" b\"#"),
        Some(theme.syntax_string)
    );

    let text = "fn f<'a>(x: &'a str) -> char { 'x' }\n";
    let spans = highlighted(text, Language::Rust);
    assert_covers(text, &spans);
    assert_eq!(fg_at(&spans, "'a"), Some(theme.text), "生命周期不是字符串");
    assert_eq!(fg_at(&spans, "'x'"), Some(theme.syntax_string));
}

#[test]
fn python_triple_quotes_hold_quotes_and_newlines() {
    let text = "doc = \"\"\"line 'a' and \"b\"\nend\"\"\"\nnext = 1\n";
    let spans = highlighted(text, Language::Python);
    assert_covers(text, &spans);
    assert_eq!(
        fg_at(&spans, "\"\"\"line 'a' and \"b\"\nend\"\"\""),
        Some(theme().syntax_string)
    );
    assert_eq!(fg_at(&spans, "1"), Some(theme().syntax_number));
}

#[test]
fn a_carriage_return_does_not_extend_a_line_comment() {
    let theme = theme();
    let text = "// 说明\r\nfn main() {}\r\n";
    let spans = highlighted(text, Language::Rust);
    assert_covers(text, &spans);
    assert_eq!(fg_at(&spans, "说明"), Some(theme.syntax_comment));
    assert_eq!(fg_at(&spans, "fn"), Some(theme.syntax_keyword));
}

#[test]
fn a_tab_stays_inside_one_span_so_columns_line_up() {
    let text = "\tlet x = 1;";
    let spans = highlighted(text, Language::Rust);
    assert_covers(text, &spans);
    let theme = theme();
    assert_eq!(fg_at(&spans, "let"), Some(theme.syntax_keyword));
}

#[test]
fn an_octal_and_a_float_are_numbers_but_a_range_is_not() {
    let theme = theme();
    let text = "let a = 0o17; let b = 1.5e3; let c = 1..2;";
    let spans = highlighted(text, Language::Rust);
    assert_eq!(fg_at(&spans, "0o17"), Some(theme.syntax_number));
    assert_eq!(fg_at(&spans, "1.5e3"), Some(theme.syntax_number));
    // `1..2` 是区间：两个数字各自成段，`..` 保持素色
    assert_eq!(fg_at(&spans, ".."), Some(theme.text));
}

#[test]
fn the_budget_falls_back_to_plain_text() {
    let theme = theme();
    let long = "x".repeat(MAX_HIGHLIGHT_BYTES + 1);
    assert!(spans(&long, Language::Rust, &theme).is_none());
    let tall = "x\n".repeat(MAX_HIGHLIGHT_LINES + 1);
    assert!(spans(&tall, Language::Rust, &theme).is_none());
    assert!(spans("", Language::Rust, &theme).is_none());
}

#[test]
fn tags_and_paths_map_to_the_expected_language() {
    assert_eq!(from_tag("rust ignore"), Some(Language::Rust));
    assert_eq!(from_tag("PY"), Some(Language::Python));
    assert_eq!(from_tag("typescript"), Some(Language::TypeScript));
    assert_eq!(from_tag("tsx"), Some(Language::TypeScript));
    assert_eq!(from_tag("mermaid"), None);
    assert_eq!(from_tag("text"), None);
    assert_eq!(from_tag(""), None);

    assert_eq!(from_path("src/main.rs"), Some(Language::Rust));
    assert_eq!(from_path("crates\\ui\\Cargo.toml"), Some(Language::Toml));
    assert_eq!(from_path("/home/x/.bashrc"), Some(Language::Bash));
    assert_eq!(from_path("web/app.tsx"), Some(Language::TypeScript));
    assert_eq!(from_path("docs/INDEX.md"), Some(Language::Markdown));
    assert_eq!(from_path("README"), None);
    assert_eq!(from_path("archive.tar.gz"), None);
    assert_eq!(from_path("Dockerfile"), None);
}

#[test]
fn clipping_keeps_only_the_requested_bytes() {
    let spans = highlighted("fn main() {}", Language::Rust);
    let text = covered(&spans);
    let mut cursor = SpanCursor::new(&spans);
    // 物理行一路往后走：游标只前进，前一行跳过的段不会再回扫
    assert_eq!(covered(&cursor.clip(0..3)), "fn ");

    let start = text.find("main").expect("needle");
    let clipped = cursor.clip(start..start + 4);
    assert_eq!(covered(&clipped), "main");
    assert_eq!(clipped[0].style.fg, Some(theme().syntax_function));

    // 半截 token 只留落在区间里的那一段
    assert_eq!(covered(&cursor.clip(start + 4..text.len())), "() {}");
    assert!(cursor.clip(text.len()..text.len()).is_empty());

    // 一段跨行（块注释）被行尾截断时，剩下的部分留给下一行
    let spans = highlighted("/* a\nb */", Language::Rust);
    let mut cursor = SpanCursor::new(&spans);
    assert_eq!(covered(&cursor.clip(0..4)), "/* a");
    assert_eq!(covered(&cursor.clip(5..9)), "b */");
}

#[test]
fn spans_or_falls_back_to_one_plain_span() {
    let theme = theme();
    let plain = spans_or("fn main() {}", None, &theme, theme.body());
    assert_eq!(covered(&plain), "fn main() {}");
    assert_eq!(plain.len(), 1, "没有语言就整段一个 span");
    assert_eq!(fg_at(&plain, "fn"), Some(theme.text));

    let known = spans_or("fn main() {}", Some(Language::Rust), &theme, theme.body());
    assert_eq!(fg_at(&known, "fn"), Some(theme.syntax_keyword));
}

/// 没归类的段落跟调用方给的 ink 走：diff 用它把正文留在增删行色上
#[test]
fn spans_with_keeps_unclassified_text_on_the_given_ink() {
    let theme = theme();
    let ink = theme.dim();
    let spans = spans_with("fn main() {}", Language::Rust, &theme, ink).expect("分词");
    assert_eq!(fg_at(&spans, "fn"), Some(theme.syntax_keyword));
    assert_eq!(fg_at(&spans, " "), Some(theme.muted), "空白跟 ink 走");
}

/// 整份文件只分词一次，再按行拆开：跨行状态不会因为逐行扫描丢掉
#[test]
fn split_lines_gives_one_entry_per_line_with_its_own_colors() {
    let theme = theme();
    let text = sanitize("fn main() {\n    /* 说明\n    还是注释 */\n}\n");
    let spans = spans_or(&text, Some(Language::Rust), &theme, theme.body());
    let lines = split_lines(&spans);
    assert_eq!(lines.len(), text.lines().count());
    let joined: Vec<String> = lines.iter().map(|line| covered(line)).collect();
    assert_eq!(
        joined,
        ["fn main() {", "    /* 说明", "    还是注释 */", "}"]
    );
    assert_eq!(fg_at(&lines[0], "fn"), Some(theme.syntax_keyword));
    assert_eq!(fg_at(&lines[1], "说明"), Some(theme.syntax_comment));
    assert_eq!(
        fg_at(&lines[2], "还是注释"),
        Some(theme.syntax_comment),
        "块注释续到下一行"
    );
}
