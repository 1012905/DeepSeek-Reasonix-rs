//! The rules. Each one is a port of the `tools/repolint` rule of the same name,
//! kept rule-for-rule so a finding survives the move to this gate with the same
//! file, line and weight.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;

use super::Finding;
use super::wireparity::{self, PairView};
use super::wireparity_table;

const STYLES_DIR: &str = "GUI/desktop-tauri/src/styles";
const CODEOWNERS_PATH: &str = ".github/CODEOWNERS";
/// Prose budget in columns; a CJK character counts as two.
const PROSE_WIDTH: usize = 500;
/// The width unit a prose excess is reported in.
const PROSE_UNIT: usize = 80;
const LAYERED_SHEETS: [&str; 2] = ["app.css", "studio.css"];
/// A file's length tracks how many cases it covers, not how many concerns it
/// carries; above this ceiling the file is doing more than one job.
const MAX_FILE_LINES: usize = 1000;
/// Translation tables are data, not code: they gain one entry per UI string, so
/// a ceiling there fires on every new label without pointing at anything worth
/// splitting.
const SIZE_EXEMPT_PREFIXES: [&str; 1] = ["GUI/desktop-tauri/src/i18n/"];
/// Source imported from another product's own repository. Its prose headers,
/// file lengths and Rust style follow that repository, so the ratchet here has
/// no standing to report them.
const FOREIGN_TREES: [&str; 1] = ["TUI/rikka/"];
const TRANSLATED_DOCS: [&str; 3] = [
    "README.zh-CN.md",
    "docs/GUIDE.zh-CN.md",
    "docs/CLI.zh-CN.md",
];

pub fn collect(root: &Path) -> Result<Vec<Finding>, String> {
    let listed = repo_files(root)?;
    let tracked: BTreeSet<String> = listed.iter().cloned().collect();
    let files: Vec<String> = listed
        .into_iter()
        .filter(|rel| !is_foreign_tree(rel))
        .collect();
    let owners = load_owner_rules(root).ok();
    let mut out = Vec::new();
    out.extend(check_stray_files(root));
    out.extend(check_file_size(&files, root));
    out.extend(check_css(root));
    out.extend(check_codeowners(&files, owners.as_deref()));
    out.extend(check_docs(root, &files, owners.as_deref()));
    out.extend(check_instruction_files(root));
    out.extend(check_dead_line_refs(root, &files, &tracked));
    out.extend(super::rust::check(&files, root));
    out.extend(super::refusal::check(root, &files));
    out.extend(check_wire_parity(root));
    Ok(out)
}

pub fn changed_paths(root: &Path) -> Result<String, String> {
    let mut seen: Vec<String> = Vec::new();
    let tracked = git_paths(
        root,
        &["diff", "--name-only", "--diff-filter=ACMRTUXB", "HEAD"],
    )?;
    let untracked = git_paths(root, &["ls-files", "--others", "--exclude-standard"])?;
    for path in tracked.into_iter().chain(untracked) {
        let path = path.trim().to_string();
        if !path.is_empty() && !seen.contains(&path) {
            seen.push(path);
        }
    }
    seen.sort();
    Ok(seen.join(","))
}

fn git_paths(root: &Path, args: &[&str]) -> Result<Vec<String>, String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|err| format!("git {}: {err}", args.join(" ")))?;
    if !output.status.success() {
        return Err(format!("git {}: exited {}", args.join(" "), output.status));
    }
    let text = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    let text = text.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    Ok(text.split('\n').map(|line| line.to_string()).collect())
}

/// The tree a reviewer sees: tracked files plus new ones git does not ignore,
/// minus anything deleted from the working tree.
fn repo_files(root: &Path) -> Result<Vec<String>, String> {
    let listed = git_paths(
        root,
        &["ls-files", "--cached", "--others", "--exclude-standard"],
    )?;
    Ok(listed
        .into_iter()
        .filter(|rel| root.join(rel).exists())
        .collect())
}

fn is_skip_dir(name: &str) -> bool {
    matches!(
        name,
        "node_modules"
            | "third_party"
            | "vendor"
            | "testdata"
            | "dist"
            | "bin"
            | ".migration-backup"
    )
}

fn has_skip_segment(rel: &str) -> bool {
    rel.split('/').any(is_skip_dir)
}

fn is_foreign_tree(rel: &str) -> bool {
    FOREIGN_TREES.iter().any(|root| rel.starts_with(root))
}

fn to_slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn finding(file: &str, line: usize, rule: &'static str, message: String, weight: u32) -> Finding {
    Finding {
        file: file.to_string(),
        line,
        rule,
        message,
        weight,
    }
}

// ---- wire parity ------------------------------------------------------------

fn check_wire_parity(root: &Path) -> Vec<Finding> {
    let mut out: Vec<Finding> = wireparity_table::READY
        .iter()
        .flat_map(|pair| {
            let view = PairView {
                go_file: pair.go_file,
                go_type: pair.go_type,
                ts_file: pair.ts_file,
                ts_type: pair.ts_type,
                rust_file: pair.rust_file,
                rust_type: pair.rust_type,
                fields: pair.fields,
            };
            wireparity::compare_pair(root, &view)
        })
        .collect();
    out.extend(wireparity::carriage_findings(root));
    out
}

// ---- stray files -----------------------------------------------------------

fn check_stray_files(root: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    walk_stray(root, root, &mut out);
    out
}

fn walk_stray(root: &Path, dir: &Path, out: &mut Vec<Finding>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        if is_dir {
            if path != root && (is_skip_dir(&name) || name.starts_with('.')) {
                continue;
            }
            walk_stray(root, &path, out);
            continue;
        }
        if name.ends_with("-e") || name.ends_with(".orig") || name.ends_with(".rej") {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            out.push(finding(
                &to_slash(rel),
                1,
                "stray-file",
                "leftover backup or patch file; delete it".to_string(),
                1,
            ));
        }
    }
}

// ---- file size -------------------------------------------------------------

/// The TypeScript ceiling that survives the Go tree. In `tools/repolint` this
/// rule read Go and TypeScript sources; only the TypeScript half has a subject
/// here, and the ceiling, the exemptions and the weight are unchanged.
fn check_file_size(files: &[String], root: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    for rel in files {
        if !(rel.ends_with(".ts") || rel.ends_with(".tsx")) {
            continue;
        }
        if is_size_exempt(rel) {
            continue;
        }
        let Ok(text) = fs::read_to_string(root.join(rel)) else {
            continue;
        };
        if is_generated(&text) {
            continue;
        }
        let lines = count_lines(&text);
        if lines <= MAX_FILE_LINES {
            continue;
        }
        out.push(finding(
            rel,
            1,
            "file-size",
            format!("{lines} lines exceeds the {MAX_FILE_LINES}-line ceiling"),
            (lines - MAX_FILE_LINES) as u32,
        ));
    }
    out
}

/// A test file's length tracks the number of cases it covers, not the number of
/// concerns it carries; splitting one scatters a single subject's table across
/// files that then have to be read together.
fn is_size_exempt(rel: &str) -> bool {
    rel.contains("/__tests__/")
        || rel.contains(".test.")
        || rel.contains(".spec.")
        || SIZE_EXEMPT_PREFIXES
            .iter()
            .any(|prefix| rel.starts_with(prefix))
}

/// `// Code generated … DO NOT EDIT.` in the first eleven lines, the same
/// window `tools/repolint` inspected.
fn is_generated(text: &str) -> bool {
    text.lines().take(11).any(|line| {
        let line = line.trim_end();
        line.starts_with("// Code generated ") && line.ends_with("DO NOT EDIT.")
    })
}

/// Line count as `tools/repolint` split it: CRLF folded, and a final newline
/// does not open an empty last line.
fn count_lines(text: &str) -> usize {
    let text = text.replace("\r\n", "\n");
    match text.strip_suffix('\n') {
        Some(rest) => rest.split('\n').count(),
        None => text.split('\n').count(),
    }
}

// ---- css -------------------------------------------------------------------

fn check_css(root: &Path) -> Vec<Finding> {
    let Ok(entries) = fs::read_dir(root.join(STYLES_DIR)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|entry| {
            entry
                .file_type()
                .map(|kind| kind.is_file())
                .unwrap_or(false)
        })
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".css"))
        .collect();
    names.sort();

    let mut out = Vec::new();
    for name in names {
        let rel = format!("{STYLES_DIR}/{name}");
        let Ok(data) = fs::read_to_string(root.join(&rel)) else {
            continue;
        };
        let important = count_important(&strip_block_comments(&data));
        if important > 0 {
            out.push(finding(
                &rel,
                1,
                "css-important",
                "stylesheet carries !important declarations; win the cascade by source order or specificity instead"
                    .to_string(),
                important,
            ));
        }
        if LAYERED_SHEETS.contains(&name.as_str()) {
            let lines = split_lines(&data).len();
            if lines > 0 {
                out.push(finding(
                    &rel,
                    1,
                    "css-size",
                    "stylesheet length is held at its recorded budget".to_string(),
                    lines as u32,
                ));
            }
        }
    }
    out
}

fn strip_block_comments(css: &str) -> String {
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i < bytes.len() && !(bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/')) {
                i += 1;
            }
            i += 2;
            continue;
        }
        let rest = &css[i..];
        let ch = rest.chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn count_important(css: &str) -> u32 {
    let bytes = css.as_bytes();
    let needle = b"important";
    let mut count = 0u32;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'!' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if bytes[j..].starts_with(needle) {
                count += 1;
                i = j + needle.len();
                continue;
            }
        }
        i += 1;
    }
    count
}

// ---- codeowners ------------------------------------------------------------

struct OwnerRule {
    line: usize,
    pattern: String,
    owners: Vec<String>,
    matcher: Matcher,
}

#[derive(Clone)]
enum Tok {
    Lit(char),
    /// `*` — anything within one path segment.
    Seg,
    /// `?` — one character within a segment.
    One,
    /// `**` — anything, separators included.
    All,
}

struct Matcher {
    anchored: bool,
    dir: bool,
    toks: Vec<Tok>,
}

impl Matcher {
    fn compile(pattern: &str) -> Matcher {
        let anchored = pattern.starts_with('/') || pattern.trim_matches('/').contains('/');
        let dir = pattern.ends_with('/');
        let body: Vec<char> = pattern.trim_matches('/').chars().collect();
        let mut toks = Vec::new();
        let mut i = 0;
        while i < body.len() {
            match body[i] {
                '*' if body.get(i + 1) == Some(&'*') => {
                    toks.push(Tok::All);
                    i += 2;
                }
                '*' => {
                    toks.push(Tok::Seg);
                    i += 1;
                }
                '?' => {
                    toks.push(Tok::One);
                    i += 1;
                }
                ch => {
                    toks.push(Tok::Lit(ch));
                    i += 1;
                }
            }
        }
        Matcher {
            anchored,
            dir,
            toks,
        }
    }

    fn is_match(&self, path: &str) -> bool {
        let chars: Vec<char> = path.chars().collect();
        let starts: Vec<usize> = if self.anchored {
            vec![0]
        } else {
            (0..=chars.len())
                .filter(|&i| i == 0 || chars[i - 1] == '/')
                .collect()
        };
        for start in starts {
            for end in start..=chars.len() {
                if !match_tokens(&self.toks, &chars[start..end]) {
                    continue;
                }
                if self.dir {
                    if end < chars.len() && chars[end] == '/' {
                        return true;
                    }
                } else if end == chars.len() || chars[end] == '/' {
                    return true;
                }
            }
        }
        false
    }
}

fn match_tokens(toks: &[Tok], rest: &[char]) -> bool {
    match toks.first() {
        None => rest.is_empty(),
        Some(Tok::Lit(ch)) => rest.first() == Some(ch) && match_tokens(&toks[1..], &rest[1..]),
        Some(Tok::One) => {
            !rest.is_empty() && rest[0] != '/' && match_tokens(&toks[1..], &rest[1..])
        }
        Some(Tok::Seg) => {
            let mut k = 0;
            loop {
                if match_tokens(&toks[1..], &rest[k..]) {
                    return true;
                }
                if k == rest.len() || rest[k] == '/' {
                    return false;
                }
                k += 1;
            }
        }
        Some(Tok::All) => {
            for k in 0..=rest.len() {
                if match_tokens(&toks[1..], &rest[k..]) {
                    return true;
                }
            }
            false
        }
    }
}

fn load_owner_rules(root: &Path) -> Result<Vec<OwnerRule>, String> {
    let data = fs::read_to_string(root.join(CODEOWNERS_PATH)).map_err(|err| err.to_string())?;
    let mut rules = Vec::new();
    for (index, raw) in data.replace("\r\n", "\n").lines().enumerate() {
        let fields: Vec<&str> = raw.split_whitespace().collect();
        if fields.is_empty() || fields[0].starts_with('#') {
            continue;
        }
        rules.push(OwnerRule {
            line: index + 1,
            pattern: fields[0].to_string(),
            owners: fields[1..].iter().map(|owner| owner.to_string()).collect(),
            matcher: Matcher::compile(fields[0]),
        });
    }
    Ok(rules)
}

/// The last matching rule, which is the one GitHub applies.
fn owners_of<'a>(rules: &'a [OwnerRule], rel: &str) -> Option<&'a OwnerRule> {
    rules.iter().rev().find(|rule| rule.matcher.is_match(rel))
}

fn check_codeowners(files: &[String], rules: Option<&[OwnerRule]>) -> Vec<Finding> {
    let Some(rules) = rules else {
        return vec![finding(
            CODEOWNERS_PATH,
            1,
            "codeowners",
            "no CODEOWNERS: nothing names who answers for a path".to_string(),
            1,
        )];
    };
    let mut out = Vec::new();
    for rule in rules {
        if rule.owners.len() < 2 || rule.owners[0] == rule.owners[1] {
            out.push(finding(
                CODEOWNERS_PATH,
                rule.line,
                "codeowners",
                format!(
                    "{} names [{}]; a rule needs a primary and a different backup",
                    rule.pattern,
                    rule.owners.join(" ")
                ),
                1,
            ));
        }
        if !files.iter().any(|rel| rule.matcher.is_match(rel)) {
            out.push(finding(
                CODEOWNERS_PATH,
                rule.line,
                "codeowners",
                format!(
                    "{} matches no file in the tree; remove the rule with the file it owned",
                    rule.pattern
                ),
                1,
            ));
        }
    }
    out
}

// ---- docs ------------------------------------------------------------------

enum DocClass {
    Document,
    Machine,
    ReleaseNote,
}

fn classify(rel: &str) -> DocClass {
    const MACHINE: [&str; 5] = [
        "README.md",
        "README.zh-CN.md",
        "REASONIX.md",
        "AGENTS.md",
        "CLAUDE.md",
    ];
    if MACHINE.contains(&rel) || rel == "docs/EXTENSION_PROTOCOL.generated.md" {
        return DocClass::Machine;
    }
    if rel.starts_with(".github/")
        || rel.starts_with(".reasonix/")
        || rel.starts_with("internal/ext/skill/builtincontent/")
        || rel.starts_with("internal/runtime/guardian/")
    {
        return DocClass::Machine;
    }
    if rel.starts_with("release-notes/") {
        return DocClass::ReleaseNote;
    }
    DocClass::Document
}

fn split_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}

fn display_width(text: &str) -> usize {
    text.chars()
        .map(|ch| {
            let code = ch as u32;
            let wide = (0x1100..=0x115F).contains(&code)
                || (0x2E80..=0x303E).contains(&code)
                || (0x3041..=0x33FF).contains(&code)
                || (0x3400..=0x4DBF).contains(&code)
                || (0x4E00..=0x9FFF).contains(&code)
                || (0xA000..=0xA4CF).contains(&code)
                || (0xAC00..=0xD7A3).contains(&code)
                || (0xF900..=0xFAFF).contains(&code)
                || (0xFE30..=0xFE6F).contains(&code)
                || (0xFF00..=0xFF60).contains(&code)
                || (0xFFE0..=0xFFE6).contains(&code)
                || (0x20000..=0x3FFFD).contains(&code);
            if wide { 2 } else { 1 }
        })
        .sum()
}

struct Block {
    line: usize,
    item: bool,
    text: String,
}

fn list_marker_end(raw: &str) -> Option<usize> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    if matches!(bytes[i], b'-' | b'*' | b'+') {
        let mut j = i + 1;
        while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
            j += 1;
        }
        return if j > i + 1 { Some(j) } else { None };
    }
    let mut j = i;
    while j < bytes.len() && bytes[j].is_ascii_digit() {
        j += 1;
    }
    if j > i && bytes.get(j) == Some(&b'.') {
        let mut k = j + 1;
        while k < bytes.len() && (bytes[k] == b' ' || bytes[k] == b'\t') {
            k += 1;
        }
        if k > j + 1 {
            return Some(k);
        }
    }
    None
}

fn prose_blocks(lines: &[&str]) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    let mut current: Option<Block> = None;
    let mut in_fence = false;
    let mut in_meta = false;
    for (index, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        if index == 0 && trimmed == "---" {
            in_meta = true;
            continue;
        }
        if in_meta {
            in_meta = trimmed != "---";
            continue;
        }
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            if let Some(block) = current.take() {
                out.push(block);
            }
            continue;
        }
        if in_fence {
            continue;
        }
        if trimmed.is_empty()
            || trimmed == ">"
            || trimmed.starts_with('#')
            || trimmed.starts_with('|')
            || trimmed.starts_with('<')
        {
            if let Some(block) = current.take() {
                out.push(block);
            }
            continue;
        }
        if let Some(end) = list_marker_end(raw) {
            if let Some(block) = current.take() {
                out.push(block);
            }
            current = Some(Block {
                line: index + 1,
                item: true,
                text: raw[end..].to_string(),
            });
            continue;
        }
        if current.is_none() {
            current = Some(Block {
                line: index + 1,
                item: false,
                text: String::new(),
            });
        }
        if let Some(block) = current.as_mut() {
            block.text.push(' ');
            block.text.push_str(trimmed.trim_start_matches(['>', ' ']));
        }
    }
    if let Some(block) = current.take() {
        out.push(block);
    }
    for block in &mut out {
        block.text = block.text.trim().to_string();
    }
    out
}

fn check_prose(rel: &str, lines: &[&str]) -> Vec<Finding> {
    let mut out = Vec::new();
    for block in prose_blocks(lines) {
        let width = display_width(&block.text);
        if width <= PROSE_WIDTH {
            continue;
        }
        let kind = if block.item { "list item" } else { "paragraph" };
        out.push(finding(
            rel,
            block.line,
            "doc-prose",
            format!("{kind} is {width} columns, over {PROSE_WIDTH}: split it into rules, steps or a table"),
            (width - PROSE_WIDTH).div_ceil(PROSE_UNIT) as u32,
        ));
    }
    out
}

fn doc_metadata(lines: &[&str]) -> Option<BTreeMap<String, String>> {
    if lines.first().map(|line| line.trim()) != Some("---") {
        return None;
    }
    let mut meta = BTreeMap::new();
    for line in &lines[1..] {
        if line.trim() == "---" {
            return Some(meta);
        }
        if let Some((key, value)) = line.split_once(':') {
            let mut value = value.trim().to_string();
            let quoted = value.chars().next().is_some_and(|ch| {
                (ch == '"' || ch == '\'') && value.len() >= 2 && value.ends_with(ch)
            });
            if quoted {
                value = value[1..value.len() - 1].to_string();
            }
            meta.insert(key.trim().to_string(), value);
        }
    }
    None
}

fn is_iso_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
}

fn check_doc_metadata(rel: &str, lines: &[&str], rules: &[OwnerRule]) -> Vec<Finding> {
    let Some(meta) = doc_metadata(lines) else {
        return vec![finding(
            rel,
            1,
            "doc-owner",
            "no metadata header: start with ---, owner, backup, status, reviewed, ---".to_string(),
            1,
        )];
    };
    let mut problems: Vec<String> = Vec::new();
    match owners_of(rules, rel) {
        Some(rule) if rule.owners.len() >= 2 => {
            let owner = meta.get("owner").map(String::as_str).unwrap_or("");
            let backup = meta.get("backup").map(String::as_str).unwrap_or("");
            if owner != rule.owners[0] || backup != rule.owners[1] {
                problems.push(format!(
                    "owner/backup {owner}/{backup} differ from CODEOWNERS line {} ({} {})",
                    rule.line, rule.owners[0], rule.owners[1]
                ));
            }
        }
        _ => problems
            .push("no CODEOWNERS rule names a primary and a backup for this path".to_string()),
    }
    let status = meta.get("status").map(String::as_str).unwrap_or("");
    if status != "active" && status != "deprecated" {
        problems.push(format!(
            "status \"{status}\" is not one of [active deprecated]"
        ));
    }
    let reviewed = meta.get("reviewed").map(String::as_str).unwrap_or("");
    if !is_iso_date(reviewed) {
        problems.push(format!("reviewed \"{reviewed}\" is not YYYY-MM-DD"));
    }
    if problems.is_empty() {
        return Vec::new();
    }
    let weight = problems.len() as u32;
    vec![finding(rel, 1, "doc-owner", problems.join("; "), weight)]
}

const RELEASE_MARK: &str = "<!-- lang:en -->";
const RELEASE_GROUPS_ZH: [&str; 5] = ["新增", "变更", "修复", "移除", "升级须知"];
const RELEASE_GROUPS_EN: [&str; 5] = ["New", "Changed", "Fixed", "Removed", "Upgrade notes"];

fn check_release_note(rel: &str, lines: &[&str]) -> Vec<Finding> {
    if let Some(index) = lines.iter().position(|line| line.trim() == RELEASE_MARK) {
        let mut first = &lines[..index];
        while let Some(last) = first.last() {
            let trimmed = last.trim();
            if trimmed.is_empty() || trimmed == "---" {
                first = &first[..first.len() - 1];
            } else {
                break;
            }
        }
        let mut out = release_note_body(rel, first, 0, &RELEASE_GROUPS_ZH);
        out.extend(release_note_body(
            rel,
            &lines[index + 1..],
            index + 1,
            &RELEASE_GROUPS_EN,
        ));
        return out;
    }
    release_note_body(rel, lines, 0, &RELEASE_GROUPS_ZH)
}

fn release_note_body(rel: &str, lines: &[&str], offset: usize, groups: &[&str]) -> Vec<Finding> {
    let mut out = Vec::new();
    for (index, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        if let Some(heading) = trimmed.strip_prefix("## ") {
            if !groups.contains(&heading.trim()) {
                out.push(finding(
                    rel,
                    offset + index + 1,
                    "release-note",
                    format!("heading \"{trimmed}\" is not one of [{}]", groups.join(" ")),
                    1,
                ));
            }
        } else if trimmed.starts_with('#') {
            out.push(finding(
                rel,
                offset + index + 1,
                "release-note",
                "only ## group headings; a change is one list item, not a section".to_string(),
                1,
            ));
        }
    }
    let mut paragraphs = 0;
    for block in prose_blocks(lines) {
        if block.item {
            if !change_reference(&block.text) {
                out.push(finding(
                    rel,
                    offset + block.line,
                    "release-note",
                    "a change names its issue, pull request or commit".to_string(),
                    1,
                ));
            }
            continue;
        }
        paragraphs += 1;
        if paragraphs > 1 {
            out.push(finding(
                rel,
                offset + block.line,
                "release-note",
                "only the first line may be a summary paragraph; state changes as list items"
                    .to_string(),
                1,
            ));
        }
        let width = display_width(&block.text);
        if width > PROSE_WIDTH {
            out.push(finding(
                rel,
                offset + block.line,
                "doc-prose",
                format!("paragraph is {width} columns, over {PROSE_WIDTH}"),
                (width - PROSE_WIDTH).div_ceil(PROSE_UNIT) as u32,
            ));
        }
    }
    out
}

fn change_reference(text: &str) -> bool {
    if text.contains("http://") || text.contains("https://") {
        return true;
    }
    let bytes = text.as_bytes();
    for index in 0..bytes.len() {
        if bytes[index] == b'#' {
            let mut end = index + 1;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end > index + 1 {
                return true;
            }
        }
    }
    let is_hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let mut index = 0;
    while index < bytes.len() {
        if !is_hex(bytes[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && is_hex(bytes[index]) {
            index += 1;
        }
        let length = index - start;
        let before_ok = start == 0 || !is_word(bytes[start - 1]);
        let after_ok = index == bytes.len() || !is_word(bytes[index]);
        if (7..=40).contains(&length) && before_ok && after_ok {
            return true;
        }
    }
    false
}

/// Archived Go-era notes under `release-notes/<line>/archive/` are history,
/// not maintained release candidates, so the doc rules do not lint them.
fn is_archived_note(rel: &str) -> bool {
    rel.strip_prefix("release-notes/")
        .is_some_and(|rest| rest.split('/').next() == Some("archive") || rest.contains("/archive/"))
}

fn check_docs(root: &Path, files: &[String], owners: Option<&[OwnerRule]>) -> Vec<Finding> {
    let mut out = Vec::new();
    for rel in files {
        if !rel.ends_with(".md")
            || rel.starts_with("benchmarks/")
            || has_skip_segment(rel)
            || is_archived_note(rel)
        {
            continue;
        }
        let Ok(data) = fs::read_to_string(root.join(rel)) else {
            continue;
        };
        let text = data.replace("\r\n", "\n");
        let lines = split_lines(&text);
        if rel.ends_with(".zh-CN.md") && !TRANSLATED_DOCS.contains(&rel.as_str()) {
            out.push(finding(
                rel,
                1,
                "doc-language",
                "only onboarding pages keep a Chinese copy; the English document is the one maintained"
                    .to_string(),
                1,
            ));
        }
        match classify(rel) {
            DocClass::ReleaseNote => out.extend(check_release_note(rel, &lines)),
            DocClass::Document => {
                if let Some(rules) = owners {
                    out.extend(check_doc_metadata(rel, &lines, rules));
                }
                out.extend(check_prose(rel, &lines));
            }
            DocClass::Machine => out.extend(check_prose(rel, &lines)),
        }
    }
    out
}

// ---- instruction budget ----------------------------------------------------

/// The root file the harness loads into every session's cache-stable prefix.
/// `CLAUDE.md` imports it rather than carrying sections of its own, so a
/// heading there would be a second copy of the same control.
const INSTRUCTION_FILES: [&str; 1] = ["AGENTS.md"];
/// A 29,336-byte copy of this file was cut at byte 24,420 on 2026-12-20 and the
/// loader says nothing when it does. The cap sits under that cut with room to
/// spare, so an ordinary rule line is not the edit that silently drops the tail.
const INSTRUCTION_BUDGET_BYTES: usize = 22_000;
/// A total under the budget is not enough: the sections a run must obey before
/// it can do damage have to sit above the truncation point, not merely inside
/// a file that is short enough to leave them a margin.
const INSTRUCTION_SAFETY_WINDOW: usize = 12_000;
/// `## Sensitive areas` fell below the observed cut; `## Gates` is the other
/// half of what a run needs before it can do damage, so both are windowed.
const INSTRUCTION_SAFETY_HEADINGS: [&str; 2] = ["## Gates", "## Sensitive areas"];

fn check_instruction_files(root: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    for rel in INSTRUCTION_FILES {
        match fs::read(root.join(rel)) {
            Ok(bytes) => out.extend(instruction_findings(rel, &bytes)),
            Err(_) => out.push(finding(
                rel,
                1,
                "instruction-budget",
                "the governed instruction file is absent, so nothing bounds the loaded copy; \
                 point INSTRUCTION_FILES at the file the loader reads"
                    .to_string(),
                1,
            )),
        }
    }
    out
}

/// The byte offsets a loader would count, so a level-2 heading is located by
/// the raw bytes rather than by decoded characters.
fn level2_headings(bytes: &[u8]) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    let mut in_fence = false;
    for (index, raw) in bytes.split(|byte| *byte == b'\n').enumerate() {
        let line = index + 1;
        let body = strip_tail_cr(raw);
        if body.starts_with(b"```") {
            in_fence = !in_fence;
        } else if !in_fence && body.starts_with(b"## ") {
            let heading = String::from_utf8_lossy(body).into_owned();
            out.push((heading, offset, line));
        }
        offset += raw.len() + 1;
    }
    out
}

fn strip_tail_cr(raw: &[u8]) -> &[u8] {
    if raw.ends_with(b"\r") {
        &raw[..raw.len() - 1]
    } else {
        raw
    }
}

fn instruction_findings(rel: &str, bytes: &[u8]) -> Vec<Finding> {
    let mut out = Vec::new();
    let total = bytes.len();
    if total > INSTRUCTION_BUDGET_BYTES {
        out.push(finding(
            rel,
            1,
            "instruction-budget",
            format!(
                "{total} bytes is {} over the {INSTRUCTION_BUDGET_BYTES}-byte budget; the loader \
                 truncates silently, so move reference prose to docs/** and keep the rules",
                total - INSTRUCTION_BUDGET_BYTES
            ),
            (total - INSTRUCTION_BUDGET_BYTES) as u32,
        ));
    }
    let headings = level2_headings(bytes);
    for wanted in INSTRUCTION_SAFETY_HEADINGS {
        match headings
            .iter()
            .find(|(heading, ..)| heading.as_str() == wanted)
        {
            None => out.push(finding(
                rel,
                1,
                "instruction-budget",
                format!(
                    "{wanted} is no longer a level-2 heading in the file; the safety window has \
                     nothing to place, so restore it above byte {INSTRUCTION_SAFETY_WINDOW}"
                ),
                1,
            )),
            Some(&(_, offset, line)) => {
                if offset > INSTRUCTION_SAFETY_WINDOW {
                    out.push(finding(
                        rel,
                        line,
                        "instruction-budget",
                        format!(
                            "{wanted} moved to byte {offset}, past the \
                             {INSTRUCTION_SAFETY_WINDOW}-byte safety window; the truncation point \
                             drops it, so move it earlier or shorten what precedes it",
                        ),
                        (offset - INSTRUCTION_SAFETY_WINDOW) as u32,
                    ));
                }
            }
        }
    }
    out
}

// ---- dead line refs ---------------------------------------------------------

/// Citation namespaces owned by this repository. A root outside this set is
/// out of scope by namespace, not by wording, so no phrase table can misfire;
/// matching is ASCII-case blind because the drift hunted here is the
/// wrong-case root itself.
const DEAD_LINE_ROOTS: [&str; 9] = [
    "Core/",
    "GUI/",
    "TUI/",
    "apps/",
    "scripts/",
    "workers/",
    "xtask/",
    "docs/",
    "release-notes/",
];

struct Citation {
    path: String,
    spec: String,
    last: usize,
    line: usize,
}

/// Characters that cannot sit inside a cited path. A backtick is not one of
/// them: a citation wrapped in inline code is the normal spelling in prose.
fn is_citation_stop(byte: u8) -> bool {
    matches!(
        byte,
        b' ' | b'\t'
            | b'\r'
            | b'`'
            | b'"'
            | b'\''
            | b'('
            | b')'
            | b'['
            | b']'
            | b'<'
            | b'>'
            | b','
            | b';'
            | b'|'
            | b':'
            | b'#'
            | b'*'
            | b'{'
            | b'}'
            | b'\\'
    )
}

/// A root counts only at a token start: mid-path hits (a URL's `…/docs/…`, a
/// nested `Core/apps/` under a longer path) are not citation spellings.
fn starts_citation(bytes: &[u8], index: usize) -> bool {
    match index.checked_sub(1).map(|prev| bytes[prev]) {
        None => true,
        Some(byte) => !(byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'/' | b'-')),
    }
}

fn matches_root_ci(bytes: &[u8], index: usize, root: &str) -> bool {
    let rest = &bytes[index..];
    rest.len() >= root.len() && rest[..root.len()].eq_ignore_ascii_case(root.as_bytes())
}

/// The `path:line` / `path:line-line` citations on one prose line.
fn line_citations(line: &str, number: usize) -> Vec<Citation> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if !starts_citation(bytes, index) {
            index += 1;
            continue;
        }
        let Some(root) = DEAD_LINE_ROOTS
            .iter()
            .find(|r| matches_root_ci(bytes, index, r))
        else {
            index += 1;
            continue;
        };
        let mut end = index + root.len();
        while end < bytes.len() && !is_citation_stop(bytes[end]) {
            end += 1;
        }
        if end >= bytes.len() || bytes[end] != b':' {
            index = end.max(index + root.len());
            continue;
        }
        let mut cursor = end + 1;
        let (Some(first), after) = read_number(bytes, cursor) else {
            index = cursor.max(index + root.len());
            continue;
        };
        cursor = after;
        let mut last = first;
        if bytes.get(cursor) == Some(&b'-')
            && let (Some(second), after) = read_number(bytes, cursor + 1)
        {
            if second < first {
                cursor = after;
                index = cursor;
                continue;
            }
            last = second;
            cursor = after;
        }
        // A path equal to its root (`Core/:12`) names nothing; malformed forms
        // stay silent so the rule only ever reports citations it can read.
        if end > index + root.len() {
            out.push(Citation {
                path: line[index..end].to_string(),
                spec: line[end + 1..cursor].to_string(),
                last,
                line: number,
            });
        }
        index = cursor;
    }
    out
}

fn read_number(bytes: &[u8], start: usize) -> (Option<usize>, usize) {
    let mut cursor = start;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
        cursor += 1;
    }
    if cursor == start {
        return (None, start);
    }
    let text = std::str::from_utf8(&bytes[start..cursor]).unwrap_or("");
    (text.parse::<usize>().ok(), cursor)
}

/// The whole check for one markdown file, resolved against the tracked list.
/// Filesystem resolution is unusable here: `test -e core/crates/…` succeeds on
/// NTFS, which would make the rule a permanent false green for the exact drift
/// (#461) it exists to catch.
fn dead_line_ref_findings(
    rel: &str,
    text: &str,
    tracked: &BTreeSet<String>,
    mut lines_of: impl FnMut(&str) -> Option<usize>,
) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for (index, line) in text.lines().enumerate() {
        // Fenced blocks carry command text and citation-format examples, not
        // references to maintain; inline code is the normal prose spelling.
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        for citation in line_citations(line, index + 1) {
            let spelled = format!("{}:{}", citation.path, citation.spec);
            if !tracked.contains(&citation.path) {
                out.push(finding(
                    rel,
                    citation.line,
                    "dead-line-ref",
                    format!("citation {spelled} names a path absent from the tracked tree"),
                    1,
                ));
                continue;
            }
            if let Some(total) = lines_of(&citation.path)
                && citation.last > total
            {
                out.push(finding(
                    rel,
                    citation.line,
                    "dead-line-ref",
                    format!("citation {spelled} names a line past the end of a {total}-line file"),
                    1,
                ));
            }
        }
    }
    out
}

fn check_dead_line_refs(root: &Path, files: &[String], tracked: &BTreeSet<String>) -> Vec<Finding> {
    let mut cache: BTreeMap<String, Option<usize>> = BTreeMap::new();
    let mut out = Vec::new();
    for rel in files {
        if !rel.ends_with(".md")
            || rel.starts_with("benchmarks/")
            || has_skip_segment(rel)
            || is_archived_note(rel)
        {
            continue;
        }
        let Ok(data) = fs::read_to_string(root.join(rel)) else {
            continue;
        };
        let text = data.replace("\r\n", "\n");
        let lines_of = |path: &str| -> Option<usize> {
            if let Some(seen) = cache.get(path) {
                return *seen;
            }
            let total = fs::read_to_string(root.join(path))
                .ok()
                .map(|d| count_lines(&d));
            cache.insert(path.to_string(), total);
            total
        };
        out.extend(dead_line_ref_findings(rel, &text, tracked, lines_of));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracked(paths: &[&str]) -> BTreeSet<String> {
        paths.iter().map(|p| p.to_string()).collect()
    }

    fn lines(map: &[(&str, usize)]) -> impl Fn(&str) -> Option<usize> {
        let map: BTreeMap<String, usize> = map.iter().map(|(p, n)| (p.to_string(), *n)).collect();
        move |path: &str| map.get(path).copied()
    }

    #[test]
    fn a_citation_under_a_declared_root_that_resolves_is_clean() {
        let set = tracked(&["Core/crates/serve/src/auth.rs"]);
        let text = "the gate lives at `Core/crates/serve/src/auth.rs:40-60` today\n";
        let findings = dead_line_ref_findings(
            "docs/x.md",
            text,
            &set,
            lines(&[("Core/crates/serve/src/auth.rs", 100)]),
        );
        assert!(findings.is_empty(), "{:?}", findings);
    }

    #[test]
    fn a_dead_citation_is_named_with_its_location() {
        let set = tracked(&["docs/README.md"]);
        let text = "intro\nsee `Core/crates/gone/src/lib.rs:12` for the seam\n";
        let findings = dead_line_ref_findings("docs/x.md", text, &set, lines(&[]));
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule, "dead-line-ref");
        assert_eq!(findings[0].file, "docs/x.md");
        assert_eq!(findings[0].line, 2);
        assert!(
            findings[0]
                .message
                .contains("Core/crates/gone/src/lib.rs:12")
        );
    }

    #[test]
    fn a_wrong_case_citation_fails_where_the_filesystem_would_pass_it() {
        // The #461 regression: NTFS resolves `core/…` to `Core/…`, so only the
        // case-sensitive tracked list can see the drift.
        let set = tracked(&["Core/crates/serve/src/auth.rs"]);
        let text = "`core/crates/serve/src/auth.rs:5` and `CORE/crates/serve/src/auth.rs:5`\n";
        let findings = dead_line_ref_findings(
            "docs/x.md",
            text,
            &set,
            lines(&[("Core/crates/serve/src/auth.rs", 100)]),
        );
        assert_eq!(findings.len(), 2, "{:?}", findings);
        assert!(
            findings
                .iter()
                .all(|f| f.message.contains("absent from the tracked tree"))
        );
    }

    #[test]
    fn a_range_end_past_the_file_line_count_fails() {
        let set = tracked(&["docs/GUIDE.md", "Core/x.rs"]);
        let text =
            "`Core/x.rs:8-14` is past EOF but `Core/x.rs:8-10` and `docs/GUIDE.md:90` are not\n";
        let findings = dead_line_ref_findings(
            "docs/x.md",
            text,
            &set,
            lines(&[("Core/x.rs", 10), ("docs/GUIDE.md", 90)]),
        );
        assert_eq!(findings.len(), 1, "{:?}", findings);
        assert!(findings[0].message.contains("past the end"));
        assert!(findings[0].message.contains("10-line"));
    }

    #[test]
    fn foreign_root_citations_are_not_evaluated() {
        // The Go oracle and the retired Electron shell are named on purpose in
        // the parity records; the declared root set, not the prose, excludes them.
        let set = tracked(&["docs/x.md"]);
        let text = "internal/foo.go:12, bar.go:3-9, App.tsx:409, chat_model.go:53-65, oauth_refresh.go:25-81\n";
        let findings = dead_line_ref_findings("docs/x.md", text, &set, lines(&[]));
        assert!(findings.is_empty(), "{:?}", findings);
    }

    #[test]
    fn a_bare_basename_citation_is_never_resolved() {
        // The rule never guesses a directory for an unrooted name.
        let set = tracked(&["Core/crates/tools/src/router_tests.rs"]);
        let text = "see `router_tests.rs:18` and `LEDGER.md:4`\n";
        let findings = dead_line_ref_findings("docs/x.md", text, &set, lines(&[]));
        assert!(findings.is_empty(), "{:?}", findings);
    }

    #[test]
    fn a_citation_inside_a_fenced_block_is_not_a_citation() {
        // Fenced blocks carry command text and format examples; the same dead
        // path outside the fence must still fire.
        let set = tracked(&[]);
        let fenced = "```md\nexample: `Core/missing/x.rs:9`\n```\n";
        assert!(dead_line_ref_findings("docs/x.md", fenced, &set, lines(&[])).is_empty());
        let prose = "```md\ntext\n```\n`Core/missing/x.rs:9` outside\n";
        assert_eq!(
            dead_line_ref_findings("docs/x.md", prose, &set, lines(&[])).len(),
            1
        );
    }

    #[test]
    fn malformed_root_forms_do_not_fire() {
        let set = tracked(&["docs/x.md"]);
        let text = "the `Core/` root holds the kernel; `Core/:12` names nothing; \
                    `docs/adr` is a directory; `docs/x.md:` has no line\n";
        let findings = dead_line_ref_findings("docs/x.md", text, &set, lines(&[]));
        assert!(findings.is_empty(), "{:?}", findings);
    }

    #[test]
    fn a_root_inside_a_url_or_longer_path_is_not_a_citation() {
        let set = tracked(&["docs/x.md"]);
        let text = "https://github.com/1012905/DeepSeek-Reasonix-rs/blob/main/docs/dead/ref.rs:9 \
                    and vendor/Core/dead.rs:3\n";
        let findings = dead_line_ref_findings("docs/x.md", text, &set, lines(&[]));
        assert!(findings.is_empty(), "{:?}", findings);
    }

    #[test]
    fn an_inline_code_wrapped_citation_is_still_scanned() {
        // Backticks are the normal prose spelling of a citation, not a fence.
        let set = tracked(&[]);
        let findings = dead_line_ref_findings(
            "docs/x.md",
            "the note (`GUI/desktop-tauri/src/dead.ts:409`) is dead\n",
            &set,
            lines(&[]),
        );
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].line, 1);
    }

    #[test]
    fn a_star_stays_within_a_segment_and_a_double_star_crosses() {
        let single = Matcher::compile("/docs/STUDIO_*.md");
        assert!(single.is_match("docs/STUDIO_PARITY.md"));
        assert!(!single.is_match("docs/design/STUDIO_PARITY.md"));

        let cross = Matcher::compile("/docs/design/**");
        assert!(cross.is_match("docs/design/anything/deeper.md"));

        let unanchored = Matcher::compile("SECURITY.md");
        assert!(unanchored.is_match("SECURITY.md"));
        assert!(unanchored.is_match("docs/SECURITY.md"));

        let dir = Matcher::compile("/scripts/");
        assert!(dir.is_match("scripts/x.sh"));
        assert!(!dir.is_match("scripts"));
    }

    #[test]
    fn a_file_inside_both_budgets_is_clean() {
        let text = "# Title\n\n## Gates\n\nrun them\n\n## Sensitive areas\n\nthe kernel\n";
        assert!(instruction_findings("AGENTS.md", text.as_bytes()).is_empty());
    }

    #[test]
    fn a_file_over_the_byte_budget_names_its_measured_size() {
        let mut text = String::from("## Gates\n\n## Sensitive areas\n\n");
        text.push_str(&"z".repeat(INSTRUCTION_BUDGET_BYTES + 7));
        let findings = instruction_findings("AGENTS.md", text.as_bytes());
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule, "instruction-budget");
        assert_eq!(
            findings[0].weight,
            (text.len() - INSTRUCTION_BUDGET_BYTES) as u32
        );
        assert!(findings[0].message.contains(&text.len().to_string()));
        assert!(findings[0].message.contains("22000"));
    }

    #[test]
    fn a_safety_heading_past_the_window_fails_even_inside_a_legal_total() {
        // The whole file can stay under the budget while the sections a run
        // needs before it can do damage sit below the cut, so the two are
        // checked apart.
        let mut text = String::from("## Gates\n\n");
        text.push_str(&"y".repeat(INSTRUCTION_SAFETY_WINDOW + 500));
        text.push_str("\n\n## Sensitive areas\n\nthe kernel\n");
        let findings = instruction_findings("AGENTS.md", text.as_bytes());
        assert_eq!(findings.len(), 1, "{:?}", findings[0].message);
        assert!(findings[0].message.contains("## Sensitive areas"));
        assert!(findings[0].message.contains("12000"));
        assert_eq!(findings[0].line, 5);
    }

    #[test]
    fn a_moved_or_renamed_safety_heading_is_reported_not_skipped() {
        let text = "# Title\n\n## Gates\n\nrun them\n\n## Retired\n\nnote\n";
        let findings = instruction_findings("AGENTS.md", text.as_bytes());
        assert_eq!(findings.len(), 1);
        assert!(findings[0].message.contains("## Sensitive areas"));
    }

    #[test]
    fn a_heading_inside_a_fenced_block_is_not_a_section() {
        let text = "## Gates\n\n```md\n## Sensitive areas\n```\n";
        let findings = instruction_findings("AGENTS.md", text.as_bytes());
        assert_eq!(findings.len(), 1);
        assert!(findings[0].message.contains("## Sensitive areas"));
    }

    #[test]
    fn an_absent_instruction_file_leaves_the_budget_unchecked() {
        let findings = check_instruction_files(Path::new("temp/no-such-root"));
        assert_eq!(findings.len(), INSTRUCTION_FILES.len());
        assert_eq!(findings[0].file, "AGENTS.md");
        assert!(findings[0].message.contains("INSTRUCTION_FILES"));
    }

    #[test]
    fn an_imported_tree_leaves_the_lint_universe() {
        // A foreign workspace arrives under its own standards, while a path that
        // merely shares its parent directory stays answerable to the ratchet.
        assert!(is_foreign_tree("TUI/rikka/docs/architecture.md"));
        assert!(is_foreign_tree("TUI/rikka/crates/app/src/lib.rs"));
        assert!(!is_foreign_tree("TUI/launch/README.md"));
        assert!(!is_foreign_tree("Core/crates/serve/src/lib.rs"));
        assert!(!is_foreign_tree("docs/parity/LEDGER.md"));
    }

    #[test]
    fn the_last_matching_rule_wins() {
        let rules = vec![
            OwnerRule {
                line: 1,
                pattern: "*".to_string(),
                owners: vec!["a".into(), "b".into()],
                matcher: Matcher::compile("*"),
            },
            OwnerRule {
                line: 2,
                pattern: "/docs/".to_string(),
                owners: vec!["c".into(), "d".into()],
                matcher: Matcher::compile("/docs/"),
            },
        ];
        let rule = owners_of(&rules, "docs/parity/LEDGER.md").unwrap();
        assert_eq!(rule.line, 2);
    }

    #[test]
    fn important_declarations_are_counted_outside_comments() {
        let css = "a{color:red !important} /* b{color:blue ! important} */ c{top:0 !  important}";
        assert_eq!(count_important(&strip_block_comments(css)), 2);
    }

    #[test]
    fn prose_width_counts_cjk_as_two_columns() {
        assert_eq!(display_width("ab中文"), 6);
    }

    #[test]
    fn an_over_wide_paragraph_is_weighted_by_the_unit() {
        let long = "x".repeat(PROSE_WIDTH + PROSE_UNIT + 1);
        let text = format!("# t\n\n{long}\n");
        let lines: Vec<&str> = split_lines(&text);
        let findings = check_prose("a.md", &lines);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].weight, 2);
    }

    #[test]
    fn a_release_note_change_needs_a_reference_and_a_heading_group() {
        let text =
            "Summary line.\n\n## New\n\n- shipped a thing\n- landed another (#12)\n\n## Notes\n";
        let lines: Vec<&str> = split_lines(text);
        let findings = check_release_note("release-notes/v1.md", &lines);
        assert!(findings.iter().any(|f| f.message.contains("is not one of")));
        assert_eq!(
            findings
                .iter()
                .filter(|f| f.rule == "release-note" && f.message.starts_with("a change names"))
                .count(),
            1
        );
    }

    #[test]
    fn a_metadata_header_is_read_until_the_closing_delimiter() {
        let text =
            "---\nowner: @a\nbackup: \"@b\"\nstatus: active\nreviewed: 2026-12-04\n---\n\nbody\n";
        let lines: Vec<&str> = split_lines(text);
        let meta = doc_metadata(&lines).unwrap();
        assert_eq!(meta.get("owner").map(String::as_str), Some("@a"));
        assert_eq!(meta.get("backup").map(String::as_str), Some("@b"));
        assert_eq!(meta.get("reviewed").map(String::as_str), Some("2026-12-04"));
    }
}
