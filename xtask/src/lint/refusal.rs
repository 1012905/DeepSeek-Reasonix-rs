//! The refusal-code ↔ Studio-key intersection: one side is a Rust string literal,
//! the other a key in a translation table, and no compiler joins them.
//!
//! Two directions are held here. A code the kernel declares that Studio has no key
//! for reaches a reader as the kernel's English; a key Studio words that nothing
//! produces is wording no request can reach. The second direction carries recorded
//! debt in `xtask/refusal-studio-keys-baseline.json`, an array that only shrinks.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use super::Finding;

/// The kernel's declared refusal vocabulary.
const REFUSE_TABLE: &str = "Core/crates/serve/src/refuse.rs";
/// Studio's wording for those codes.
const SAID_TABLE: &str = "GUI/desktop-tauri/src/i18n/kernel.ts";
/// Recorded debt: keys Studio still words that no kernel source produces.
pub const ORPHAN_TABLE: &str = "xtask/refusal-studio-keys-baseline.json";
const RULE: &str = "refusal-studio-keys";
/// The call shapes that hand a refusal identity to the wire. `with_param` stays out
/// on purpose: its first argument names a placeholder, not a code.
const CODE_CALLS: [&str; 2] = ["::new(\"", "::with_detail(\""];
/// The declaration the wording table is located by.
const SAID_HEADER: &str = "const SAID";

/// A read this shallow means the anchors no longer match the source, and an empty
/// vocabulary would pass the gate by finding nothing. Each floor sits well under the
/// count today so a table that halves still reports itself broken.
const MINIMAL_READS: [(&str, usize); 3] = [
    (REFUSE_TABLE, 200),
    (SAID_TABLE, 500),
    (KERNEL_SURFACE, 500),
];
const KERNEL_SURFACE: &str = "Core/crates src";

/// An identity whose last segment is also a file suffix is a path, not a code.
const FILE_SUFFIXES: [&str; 29] = [
    "json", "toml", "yaml", "yml", "md", "rs", "txt", "lock", "sh", "ps1", "html", "css", "js",
    "ts", "exe", "py", "go", "csv", "log", "pid", "ini", "cfg", "bin", "dat", "db", "sqlite",
    "png", "svg", "mjs",
];

/// A refusal identity: two or more dot-separated `[a-z][a-z0-9_]*` segments.
fn is_code(value: &str) -> bool {
    let segments: Vec<&str> = value.split('.').collect();
    if segments.len() < 2 || !segments.iter().all(|segment| is_segment(segment)) {
        return false;
    }
    !FILE_SUFFIXES.contains(&segments[segments.len() - 1])
}

fn is_segment(value: &str) -> bool {
    let mut bytes = value.bytes();
    matches!(bytes.next(), Some(first) if first.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// A source with comments blanked and strings kept, so a code quoted in prose cannot
/// stand in for one declared. Newlines survive: reported lines stay true.
fn strip_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    let mut mode = Mode::Code;
    while index < bytes.len() {
        let byte = bytes[index];
        let rest = &bytes[index..];
        match mode {
            Mode::Block if rest.starts_with(b"*/") => {
                mode = Mode::Code;
                index += 2;
                out.extend_from_slice(b"  ");
            }
            Mode::Block => {
                out.push(if byte == b'\n' { b'\n' } else { b' ' });
                index += 1;
            }
            Mode::Line => {
                out.push(if byte == b'\n' { b'\n' } else { b' ' });
                mode = if byte == b'\n' {
                    Mode::Code
                } else {
                    Mode::Line
                };
                index += 1;
            }
            Mode::String if byte == b'\\' => {
                out.push(byte);
                index += 1;
                if index < bytes.len() {
                    out.push(bytes[index]);
                    index += 1;
                }
            }
            Mode::String => {
                out.push(byte);
                mode = if byte == b'"' {
                    Mode::Code
                } else {
                    Mode::String
                };
                index += 1;
            }
            Mode::Code if rest.starts_with(b"/*") => {
                mode = Mode::Block;
                index += 2;
                out.extend_from_slice(b"  ");
            }
            Mode::Code if rest.starts_with(b"//") => {
                mode = Mode::Line;
                index += 2;
                out.extend_from_slice(b"  ");
            }
            Mode::Code => {
                out.push(byte);
                mode = if byte == b'"' {
                    Mode::String
                } else {
                    Mode::Code
                };
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Code,
    Block,
    Line,
    String,
}

/// The body of the string literal whose opening quote sits at `from`, and the offset
/// just past its closing quote.
fn quoted(line: &str, from: usize) -> Option<(&str, usize)> {
    let bytes = line.as_bytes();
    if bytes.get(from) != Some(&b'"') {
        return None;
    }
    let mut index = from + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'"' => return Some((&line[from + 1..index], index + 1)),
            _ => index += 1,
        }
    }
    None
}

/// `pub const NAME: &str = "x.y";` — the declared form the table is built from.
fn const_code(trimmed: &str) -> Option<&str> {
    let rest = trimmed.strip_prefix("pub ").unwrap_or(trimmed);
    let rest = rest.strip_prefix("const ")?;
    let (name, tail) = rest.split_once(':')?;
    if name.is_empty()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return None;
    }
    let (ty, value) = tail.split_once('=')?;
    if !ty.contains("str") {
        return None;
    }
    let (code, _) = quoted(value.trim_start(), 0)?;
    is_code(code).then_some(code)
}

/// A line that is nothing but `"x.y",` — a wrapped argument, the other way a refusal
/// reaches the wire.
fn bare_code(trimmed: &str) -> Option<&str> {
    let (code, end) = quoted(trimmed, 0)?;
    let tail = trimmed[end..].trim_end();
    let bare = tail.is_empty() || tail == ",";
    (bare && is_code(code)).then_some(code)
}

/// `=> "x.y"` — a match arm handing the identity back.
fn arm_code(line: &str) -> Option<&str> {
    let at = line.find("=>")?;
    let (code, _) = quoted(line[at + 2..].trim_start(), 0)?;
    is_code(code).then_some(code)
}

/// Every identity a Rust source declares, each with the first site that named it.
fn scan_rust(src: &str, origin: &str) -> Vocabulary {
    let mut vocab = Vocabulary::default();
    for (index, line) in src.lines().enumerate() {
        let number = index + 1;
        let trimmed = line.trim_start();
        for code in [const_code(trimmed), bare_code(trimmed), arm_code(line)]
            .into_iter()
            .flatten()
        {
            vocab.add(code, origin, number);
        }
        for needle in CODE_CALLS {
            let Some(found) = line.find(needle) else {
                continue;
            };
            if let Some((code, _)) = quoted(line, found + needle.len() - 1) {
                vocab.add(code, origin, number);
            }
        }
    }
    vocab
}

/// The offset of the `}` that closes the brace opened at `open`.
fn matching_brace(src: &str, open: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut depth = 0usize;
    let mut index = open;
    let mut in_string = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if byte == b'\\' {
                index += 1;
            } else if byte == b'"' {
                in_string = false;
            }
        } else if byte == b'"' {
            in_string = true;
        } else if byte == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        } else if byte == b'{' {
            depth += 1;
        }
        index += 1;
    }
    None
}

/// The `SAID` keys: a quoted literal followed by `:`, inside the object its own
/// declaration opens. Nothing outside that body is a wording.
fn scan_said(src: &str) -> Option<Vocabulary> {
    let header = src.find(SAID_HEADER)?;
    let open = src[header..].find('{')? + header;
    let close = matching_brace(src, open)?;
    let base = src[..open].lines().count();
    let mut vocab = Vocabulary::default();
    for (index, line) in src[open..close].lines().enumerate() {
        let trimmed = line.trim();
        let Some((key, end)) = quoted(trimmed, 0) else {
            continue;
        };
        if !trimmed[end..].trim_start().starts_with(':') || !is_code(key) {
            continue;
        }
        vocab.add(key, SAID_TABLE, base + index);
    }
    Some(vocab)
}

#[derive(Clone, Debug, Default)]
struct Vocabulary {
    entries: BTreeMap<String, (String, usize)>,
}

impl Vocabulary {
    fn add(&mut self, code: &str, origin: &str, line: usize) {
        self.entries
            .entry(code.to_string())
            .or_insert_with(|| (origin.to_string(), line));
    }

    fn holds(&self, code: &str) -> bool {
        self.entries.contains_key(code)
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    /// Codes here that `answer` does not carry, each with its first named site.
    fn unanswered_by(&self, answer: &Vocabulary) -> Vec<(String, String, usize)> {
        self.entries
            .iter()
            .filter(|(code, _)| !answer.holds(code))
            .map(|(code, (origin, line))| (code.clone(), origin.clone(), *line))
            .collect()
    }

    fn site(&self, code: &str) -> String {
        self.entries
            .get(code)
            .map(|(origin, line)| format!("{origin}:{line}"))
            .unwrap_or_default()
    }
}

/// The kernel-wide producer set. Integration tests are excluded: they quote a code
/// without emitting one.
fn kernel_vocabulary(root: &Path, files: &[String]) -> Vocabulary {
    let mut merged = Vocabulary::default();
    for rel in files {
        if !is_kernel_source(rel) {
            continue;
        }
        let Ok(text) = fs::read_to_string(root.join(rel)) else {
            continue;
        };
        let source = strip_comments(&text.replace("\r\n", "\n"));
        for (code, site) in scan_rust(&source, rel).entries {
            merged.entries.entry(code).or_insert(site);
        }
    }
    merged
}

fn is_kernel_source(rel: &str) -> bool {
    rel.starts_with("Core/crates/")
        && rel.ends_with(".rs")
        && rel.contains("/src/")
        && !rel.contains("/tests/")
        && !rel.ends_with("_test.rs")
        && !rel.ends_with("_tests.rs")
}

/// The recorded orphans: one string per line of the array, read without a JSON
/// dependency the way `ports` reads its own baseline.
fn load_recorded(root: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(root.join(ORPHAN_TABLE)) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| quoted(line.trim_start(), 0))
        .map(|(code, _)| code.to_string())
        .collect()
}

/// Whether the read of the recorded table can be trusted, judged from its shape: a real
/// read carries rows and one row per code. The row count proves nothing — retiring an
/// orphan whose producer landed shrinks it by design, and a row lost by accident is
/// separately named as an unrecorded orphan.
fn orphan_read_defect(rows: &[String]) -> Option<String> {
    if rows.is_empty() {
        return Some(format!(
            "{ORPHAN_TABLE} is unreadable, so the reverse direction has no recorded \
                debt to compare against"
        ));
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let duplicate = rows.iter().find(|row| !seen.insert(row.as_str()))?;
    Some(format!(
        "{ORPHAN_TABLE} records \"{duplicate}\" twice, so a row the anchors lost reads \
            exactly like a row the burn-down retired"
    ))
}

fn broken(path: &str, detail: String) -> Finding {
    Finding {
        file: path.to_string(),
        line: 1,
        rule: RULE,
        message: detail,
        weight: 1,
    }
}

/// Both directions over read vocabularies, so a synthetic pair can decide the whole
/// rule without a filesystem.
fn intersection(
    declared: &Vocabulary,
    said: &Vocabulary,
    producers: &Vocabulary,
    recorded: &BTreeSet<String>,
) -> Vec<Finding> {
    let mut out = Vec::new();
    for (code, origin, line) in declared.unanswered_by(said) {
        out.push(Finding {
            file: origin,
            line,
            rule: RULE,
            message: format!("{SAID_TABLE} has no key for the declared code \"{code}\""),
            weight: 1,
        });
    }
    for (code, (origin, line)) in said
        .entries
        .iter()
        .filter(|(code, _)| !producers.holds(code) && !recorded.contains(code.as_str()))
    {
        out.push(Finding {
            file: origin.clone(),
            line: *line,
            rule: RULE,
            message: format!(
                "\"{code}\" is worded and produced by nothing; {ORPHAN_TABLE} carries that \
                 debt only while its producer is unwritten"
            ),
            weight: 1,
        });
    }
    for code in recorded {
        if let Some(answer) = answered(producers, said, code) {
            out.push(Finding {
                file: ORPHAN_TABLE.to_string(),
                line: 1,
                rule: RULE,
                message: format!("{code} is recorded as an orphan and {answer} answers it now"),
                weight: 1,
            });
        }
    }
    out
}

/// A recorded orphan stops being owed once something produces it, or once nothing
/// words it any more: either way the array has to lose the entry.
fn answered(producers: &Vocabulary, said: &Vocabulary, code: &str) -> Option<String> {
    if producers.holds(code) {
        return Some(producers.site(code));
    }
    if !said.holds(code) {
        return Some(format!("{SAID_TABLE} words nothing under it"));
    }
    None
}

pub fn check(root: &Path, files: &[String]) -> Vec<Finding> {
    let declared = read_table(root, REFUSE_TABLE, |source| {
        Some(scan_rust(source, REFUSE_TABLE))
    });
    let said = read_table(root, SAID_TABLE, scan_said);
    let producers = kernel_vocabulary(root, files);
    let found = [
        declared.as_ref().map_or(0, Vocabulary::len),
        said.as_ref().map_or(0, Vocabulary::len),
        producers.len(),
    ];
    for (index, (path, floor)) in MINIMAL_READS.iter().enumerate() {
        if found[index] < *floor {
            return vec![broken(
                path,
                format!(
                    "{path} yields {} refusal identities, under the {floor} the anchors need \
                        before a clean run means anything",
                    found[index]
                ),
            )];
        }
    }
    let Some(declared) = declared else {
        return Vec::new();
    };
    let Some(said) = said else {
        return Vec::new();
    };
    let rows = load_recorded(root);
    if let Some(defect) = orphan_read_defect(&rows) {
        return vec![broken(ORPHAN_TABLE, defect)];
    }
    let recorded: BTreeSet<String> = rows.into_iter().collect();
    intersection(&declared, &said, &producers, &recorded)
}

/// One table read, comments blanked, into the vocabulary its own anchors declare.
fn read_table(
    root: &Path,
    path: &str,
    parse: impl Fn(&str) -> Option<Vocabulary>,
) -> Option<Vocabulary> {
    let text = fs::read_to_string(root.join(path)).ok()?;
    parse(&strip_comments(&text.replace("\r\n", "\n")))
}

/// How much recorded debt the reverse direction still carries, for the verdict line.
pub fn recorded_count(root: &Path) -> usize {
    load_recorded(root).len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocab(codes: &[&str]) -> Vocabulary {
        let mut vocab = Vocabulary::default();
        for (index, code) in codes.iter().enumerate() {
            vocab.add(code, "fixture", index + 1);
        }
        vocab
    }

    fn set(codes: &[&str]) -> BTreeSet<String> {
        codes.iter().map(|code| code.to_string()).collect()
    }

    #[test]
    fn a_refusal_hole_fails_and_a_worded_code_does_not() {
        let declared = vocab(&["plugin.start_failed", "config.unparsed"]);
        let producers = vocab(&["plugin.start_failed", "config.unparsed"]);
        let recorded = BTreeSet::new();
        let holes = intersection(
            &declared,
            &vocab(&["config.unparsed"]),
            &producers,
            &recorded,
        );
        assert_eq!(holes.len(), 1, "the unworn code must be named: {holes:?}");
        assert_eq!(holes[0].rule, RULE);
        assert!(holes[0].message.contains("plugin.start_failed"));
        assert_eq!(holes[0].file, "fixture");

        let worded = vocab(&["plugin.start_failed", "config.unparsed"]);
        assert!(
            intersection(&declared, &worded, &producers, &recorded).is_empty(),
            "a declared code with a key is the green side of the same pair"
        );
    }

    #[test]
    fn an_unrecorded_orphan_fails_and_a_recorded_one_waits() {
        let declared = vocab(&["config.unparsed"]);
        let said = vocab(&["config.unparsed", "go.only_key"]);
        let producers = vocab(&["config.unparsed"]);
        let fresh = intersection(&declared, &said, &producers, &BTreeSet::new());
        assert_eq!(fresh.len(), 1, "a new orphan needs its entry: {fresh:?}");
        assert!(fresh[0].message.contains("go.only_key"));

        let recorded = set(&["go.only_key"]);
        assert!(
            intersection(&declared, &said, &producers, &recorded).is_empty(),
            "recorded debt is tolerated, not re-reported"
        );
    }

    #[test]
    fn a_recorded_orphan_that_stops_being_one_must_leave_the_array() {
        let declared = vocab(&["config.unparsed"]);
        let said = vocab(&["config.unparsed", "go.only_key"]);
        let producers = vocab(&["config.unparsed"]);
        let recorded = set(&["go.only_key"]);
        assert!(intersection(&declared, &said, &producers, &recorded).is_empty());

        // The producer landed: the entry is no longer debt and the array has to shrink.
        let landed = vocab(&["config.unparsed", "go.only_key"]);
        let findings = intersection(&declared, &said, &landed, &recorded);
        assert_eq!(
            findings.len(),
            1,
            "a landed orphan must be named: {findings:?}"
        );
        assert_eq!(findings[0].file, ORPHAN_TABLE);

        // Studio dropped the wording, so nothing can reach the entry either.
        let unworn = vocab(&["config.unparsed"]);
        let findings = intersection(&declared, &unworn, &producers, &recorded);
        assert_eq!(
            findings.len(),
            1,
            "a dead entry must be named: {findings:?}"
        );
        assert_eq!(findings[0].file, ORPHAN_TABLE);
    }

    #[test]
    fn the_rust_anchors_read_declarations_not_prose() {
        let src = strip_comments(
            "pub const CONFIG_UNPARSED: &str = \"config.unparsed\";\n\
             // pub const RETIRED: &str = \"retired.gone\";\n\
             pub const BODY_LIMIT: usize = 64;\n\
             pub const CATALOG: &str = \"manifest.json\";\n\
             pub const UPPER_CASE: &str = \"Not.A.Code\";\n",
        );
        let found = scan_rust(&src, "fixture");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found.holds("config.unparsed"));
    }

    #[test]
    fn a_code_argument_counts_and_a_placeholder_does_not() {
        let src = strip_comments(
            "        Self::new(\"config.unparsed\", m).with_param(\"path\", p);\n\
             let r = Reason::with_detail(\"hooks.blocked\", d);\n\
             let s = Reason::new(CONST_NAME, \"the kernel says config.unparsed here\");\n",
        );
        let found = scan_rust(&src, "fixture");
        assert!(found.holds("config.unparsed"), "{found:?}");
        assert!(found.holds("hooks.blocked"), "{found:?}");
        assert_eq!(
            found.len(),
            2,
            "a sentence and a placeholder name are not codes"
        );
    }

    #[test]
    fn a_wrapped_argument_and_a_match_arm_both_produce() {
        let src = strip_comments(
            "    refuse(\n        \"update.disk\",\n        message,\n    );\n\
             fn code(&self) -> &str {\n        match self { A => \"runtime.rebuild_failed\", _ => \"\" }\n    }\n",
        );
        let found = scan_rust(&src, "fixture");
        assert!(found.holds("update.disk"), "{found:?}");
        assert!(found.holds("runtime.rebuild_failed"), "{found:?}");
    }

    #[test]
    fn said_keys_come_from_the_table_body_only() {
        let src = strip_comments(
            "const WIDTH = 2;\nconst SAID: Record<string, string> = {\n  \"a.one\": \"k.one\",\n \
             // \"a.commented\": \"k.commented\",\n  bare: \"a.bare\",\n};\n\
             const OTHER = { \"a.outside\": \"k.outside\" };\n",
        );
        let found = scan_said(&src).expect("the SAID body");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found.holds("a.one"));
    }

    #[test]
    fn a_table_the_anchors_cannot_read_reports_itself_broken() {
        let files: Vec<String> = Vec::new();
        let missing = Path::new(env!("CARGO_MANIFEST_DIR")).join("no-such-dir");
        let findings = check(&missing, &files);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].message.contains("yields 0 refusal identities"));
    }

    #[test]
    fn the_committed_tree_is_held_with_no_recorded_hole() {
        let root = crate::manifest::repo_root();
        let files = tracked_kernel_sources(&root);
        let findings = check(&root, &files);
        assert!(
            findings.is_empty(),
            "the shipped pair owes a fix: {findings:?}"
        );

        // A clean run only counts if the same read really is large: an extractor that
        // silently matched nothing would also report zero findings.
        let declared = scan_rust(
            &strip_comments(&fs::read_to_string(root.join(REFUSE_TABLE)).unwrap()),
            REFUSE_TABLE,
        );
        // The declared side is the producer vocabulary: it grows as codes land, so a floor
        // under it is a read check, unlike the recorded table's shrinking row count.
        assert!(
            declared.len() > 250,
            "only {} declared codes read",
            declared.len()
        );
        // What makes a clean run mean something on the recorded side is the read's shape,
        // never its size: burn-down retires rows until the table reaches zero.
        let rows = load_recorded(&root);
        assert!(
            orphan_read_defect(&rows).is_none(),
            "the recorded read is not a credible read"
        );
        assert_eq!(recorded_count(&root), rows.len());
    }

    /// The rule's own universe for a real-tree read: the crate sources, from disk.
    fn tracked_kernel_sources(root: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![root.join("Core/crates")];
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
                let rel = path
                    .strip_prefix(root)
                    .unwrap_or(path.as_path())
                    .to_string_lossy()
                    .replace('\\', "/");
                if is_kernel_source(&rel) {
                    out.push(rel);
                }
            }
        }
        out.sort();
        out
    }

    fn orphans(count: usize) -> Vec<String> {
        (0..count)
            .map(|index| format!("orph.code_{index}"))
            .collect()
    }

    fn write(root: &Path, rel: &str, content: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// A tree whose three reads agree: `orphans` are worded, `landed` among them also have a
    /// producer, and `rows` are recorded — so the rule can be judged at a size the real
    /// table need never be.
    fn written_root(
        tag: &str,
        orphans: &[String],
        landed: &[String],
        rows: &[String],
    ) -> (std::path::PathBuf, Vec<String>) {
        let root = std::env::temp_dir().join(format!("xtask-refusal-{tag}"));
        let _ = fs::remove_dir_all(&root);
        let mut declared = String::new();
        for index in 0..200 {
            declared.push_str(&format!(
                "pub const R{index}: &str = \"gen.code_{index}\";\n"
            ));
        }
        let mut produced = String::new();
        for index in 0..500 {
            produced.push_str(&format!(
                "pub const P{index}: &str = \"prod.code_{index}\";\n"
            ));
        }
        for (index, code) in landed.iter().enumerate() {
            produced.push_str(&format!("pub const L{index}: &str = \"{code}\";\n"));
        }
        let mut said = String::from("const SAID: Record<string, string> = {\n");
        let worded = (0..200)
            .map(|index| format!("gen.code_{index}"))
            .chain((0..500).map(|index| format!("prod.code_{index}")))
            .chain(orphans.iter().cloned());
        for code in worded {
            said.push_str(&format!("  \"{code}\": \"k.{code}\",\n"));
        }
        said.push_str("};\n");
        let body = rows
            .iter()
            .map(|code| format!("  \"{code}\","))
            .collect::<Vec<_>>()
            .join("\n");
        write(&root, REFUSE_TABLE, &declared);
        write(&root, "Core/crates/kernel/src/lib.rs", &produced);
        write(&root, SAID_TABLE, &said);
        write(&root, ORPHAN_TABLE, &format!("[\n{body}\n]\n"));
        let files = vec![
            REFUSE_TABLE.to_string(),
            "Core/crates/kernel/src/lib.rs".to_string(),
        ];
        (root, files)
    }

    #[test]
    fn a_burned_down_orphan_table_is_a_clean_read_at_any_size() {
        let owed = orphans(302);
        let (root, files) = written_root("burned-full", &owed, &[], &owed);
        let held = check(&root, &files);
        assert!(held.is_empty(), "a consistent table owes nothing: {held:?}");

        // Three producers landed and three rows retired: the same worded keys, three rows
        // fewer recorded — exactly the shape a burn-down wave leaves behind.
        let landed = owed[owed.len() - 3..].to_vec();
        let kept = &owed[..owed.len() - 3];
        let (shrunk, shrunk_files) = written_root("burned-short", &owed, &landed, kept);
        let verdict = check(&shrunk, &shrunk_files);
        assert!(
            verdict.is_empty(),
            "retiring rows must not read as a broken gate: {verdict:?}"
        );
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&shrunk);
    }

    #[test]
    fn a_row_dropped_from_the_table_is_named_as_an_unrecorded_orphan() {
        let owed = orphans(40);
        let kept = &owed[..37];
        let (root, files) = written_root("dropped-row", &owed, &[], kept);
        let findings = check(&root, &files);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(
            findings.len(),
            3,
            "each lost row is its own finding: {findings:?}"
        );
        for index in 37..40 {
            let code = format!("orph.code_{index}");
            assert!(
                findings.iter().any(|f| f.message.contains(&code)),
                "{code} was dropped without being named"
            );
        }
    }

    #[test]
    fn a_folded_orphan_table_reports_the_read_broken() {
        let owed = orphans(40);
        let mut rows = owed.clone();
        let repeated = rows[7].clone();
        rows.push(repeated);
        let (root, files) = written_root("folded", &owed, &[], &rows);
        let findings = check(&root, &files);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(
            findings.len(),
            1,
            "the shape, not the size, is the hole: {findings:?}"
        );
        assert_eq!(findings[0].file, ORPHAN_TABLE);
        assert!(
            findings[0].message.contains("twice")
                && findings[0].message.contains("burn-down retired"),
            "the finding must name what the read can no longer prove: {}",
            findings[0].message
        );
    }

    #[test]
    fn an_empty_orphan_table_still_reports_itself_broken() {
        let owed = orphans(40);
        let (root, files) = written_root("emptied", &owed, &[], &[]);
        let findings = check(&root, &files);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].file, ORPHAN_TABLE);
        assert!(
            findings[0].message.contains("is unreadable"),
            "{}",
            findings[0].message
        );
    }
}
