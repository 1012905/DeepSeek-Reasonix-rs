//! Parity ledger validation (AGENTS.md §Parity ledger).
//!
//! "cargo xtask parity --check" parses docs/parity/LEDGER.md and fails on:
//! malformed rows, duplicate IDs, empty cells, unknown statuses, a done or
//! blocked row whose Evidence is empty or a "pending"/"-"/"—" sentinel, a
//! deferred row that names no target release or one that is not ordered
//! strictly later than the studio release in Cargo.toml, and an
//! intentional-break row without "docs/adr/". Every in-scope behavior owns
//! exactly one row; the ledger is the single source of truth for rewrite
//! progress.
//!
//! A done or intentional-break row's `path:line` anchors are additionally
//! resolved against the working tree (case-sensitive, via `git ls-files`, so
//! NTFS spelling cannot pass a drifted case); unresolved ones are tolerated
//! only while recorded in `xtask/ledger-baseline.json`. The claim is anchor
//! existence, never a test outcome: this gate reads bytes, it never runs one.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

use crate::manifest::repo_root;

const LEDGER_REL: &str = "docs/parity/LEDGER.md";

const HEADER: [&str; 6] = ["ID", "Area", "Reference", "Rust", "Status", "Evidence"];

pub const STATUSES: [&str; 6] = [
    "todo",
    "wip",
    "done",
    "blocked",
    "deferred",
    "intentional-break",
];

/// One ledger table row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub line_no: usize,
    pub cells: [String; 6],
}

impl Row {
    pub fn id(&self) -> &str {
        &self.cells[0]
    }

    pub fn status(&self) -> &str {
        &self.cells[4]
    }

    pub fn evidence(&self) -> &str {
        &self.cells[5]
    }
}

/// Validation failures: (markdown line number, message). Line 0 marks
/// file-level problems such as a missing header.
pub type Violation = (usize, String);

const BASELINE_REL: &str = "xtask/ledger-baseline.json";

/// Extensions whose `path:line` spelling is a machine-checkable anchor. The
/// same shape `lint`'s dead-line-ref reads, widened to every extension the
/// ledger actually cites.
const ANCHOR_EXTS: [&str; 16] = [
    "rs", "go", "ts", "tsx", "js", "mjs", "md", "json", "toml", "yaml", "yml", "vue", "py", "sh",
    "sql", "html",
];

/// One `path:line[-line][,line...]` citation. `key` is the spelling the
/// baseline records; `nums` are every line number it cites.
#[derive(Debug, PartialEq, Eq)]
struct Anchor {
    key: String,
    path: String,
    nums: Vec<usize>,
}

fn is_path_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'/' | b'-')
}

/// The path-shaped anchors in one cell, maximal path-byte runs ending in a
/// known extension plus at least one line number. Malformed tails (`:`, `:a`)
/// are not citations; the scanner only ever reads anchors it can check.
fn scan_anchors(text: &str) -> Vec<Anchor> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if !is_path_byte(bytes[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && is_path_byte(bytes[index]) {
            index += 1;
        }
        let token = &text[start..index];
        let Some(dot) = token.rfind('.') else {
            continue;
        };
        if !ANCHOR_EXTS.contains(&&token[dot + 1..]) {
            continue;
        }
        if bytes.get(index) != Some(&b':') {
            continue;
        }
        let mut cursor = index + 1;
        let mut nums = Vec::new();
        while let Some(digit) = read_line_number(bytes, &mut cursor) {
            nums.push(digit);
            if matches!(bytes.get(cursor), Some(&b'-') | Some(&b','))
                && matches!(bytes.get(cursor + 1), Some(b) if b.is_ascii_digit())
            {
                cursor += 1;
                continue;
            }
            break;
        }
        if nums.is_empty() {
            continue;
        }
        let path = token.strip_prefix("./").unwrap_or(token);
        out.push(Anchor {
            key: format!("{path}:{}", &text[index + 1..cursor]),
            path: path.to_string(),
            nums,
        });
        index = cursor;
    }
    out
}

/// One decimal run at `cursor`, advancing it past the digits.
fn read_line_number(bytes: &[u8], cursor: &mut usize) -> Option<usize> {
    let start = *cursor;
    while *cursor < bytes.len() && bytes[*cursor].is_ascii_digit() {
        *cursor += 1;
    }
    if *cursor == start {
        return None;
    }
    std::str::from_utf8(&bytes[start..*cursor])
        .ok()?
        .parse()
        .ok()
}

/// Splits a markdown table line into trimmed cells; None for non-table lines.
fn split_row(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if !trimmed.starts_with('|') {
        return None;
    }
    let inner = trimmed.trim_start_matches('|').trim_end_matches('|');
    Some(
        inner
            .split('|')
            .map(|cell| cell.trim().to_owned())
            .collect(),
    )
}

/// A ledger ID: uppercase area, hyphen, alphanumeric index (CLI-001, ROUTE-012).
pub fn valid_id(id: &str) -> bool {
    let Some((area, index)) = id.split_once('-') else {
        return false;
    };
    !area.is_empty()
        && area.starts_with(|c: char| c.is_ascii_uppercase())
        && area
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        && !index.is_empty()
        && index.chars().all(|c| c.is_ascii_alphanumeric())
}

/// A markdown table separator row (--- cells).
fn is_separator(cells: &[String]) -> bool {
    !cells.is_empty()
        && cells
            .iter()
            .all(|cell| !cell.is_empty() && cell.chars().all(|ch| ch == '-'))
}

/// Resolves every path-shaped anchor in the Evidence of done and
/// intentional-break rows. An anchor resolves when its path is in the tracked
/// tree (exact case) and every cited line is within the file. An unresolved
/// anchor is tolerated only up to the occurrences recorded in the baseline;
/// beyond that it is new debt and fails. Returns the violations plus recorded
/// anchors no longer cited (reclaimable).
pub fn check_anchors(
    md: &str,
    tracked: &BTreeSet<String>,
    baseline: &BTreeMap<String, usize>,
    lines_of: &mut dyn FnMut(&str) -> Option<usize>,
) -> (Vec<Violation>, Vec<String>) {
    let mut violations = Vec::new();
    let mut unresolved: BTreeMap<String, usize> = BTreeMap::new();
    let mut header_seen = false;
    for (idx, line) in md.lines().enumerate() {
        let line_no = idx + 1;
        let Some(cells) = split_row(line) else {
            continue;
        };
        if !header_seen {
            if is_separator(&cells) {
                continue;
            }
            if cells.len() == HEADER.len() && cells.iter().zip(HEADER).all(|(cell, h)| cell == h) {
                header_seen = true;
            }
            continue;
        }
        if cells.len() != HEADER.len() || is_separator(&cells) {
            continue;
        }
        if !matches!(cells[4].as_str(), "done" | "intentional-break") {
            continue;
        }
        for anchor in scan_anchors(&cells[5]) {
            let reason = if tracked.contains(&anchor.path) {
                match lines_of(anchor.path.as_str()) {
                    None => Some("the cited tracked file could not be read".to_owned()),
                    Some(total) => anchor
                        .nums
                        .iter()
                        .filter(|n| **n > total)
                        .max()
                        .map(|past| format!("line {past} is past the end of a {total}-line file")),
                }
            } else if anchored_at_ci_root(tracked, &anchor.path) {
                // The #461 class: NTFS would resolve a drifted case, so only an
                // exact tracked match counts.
                Some(format!(
                    "{} differs in case from a tracked path",
                    anchor.path
                ))
            } else {
                Some("absent from the tracked tree".to_owned())
            };
            let Some(reason) = reason else {
                continue;
            };
            *unresolved.entry(anchor.key.clone()).or_default() += 1;
            let seen = unresolved[&anchor.key];
            push_anchor_violation(
                &mut violations,
                line_no,
                &cells[0],
                &anchor.key,
                baseline,
                seen,
                &reason,
            );
        }
    }
    let reclaimable = baseline
        .keys()
        .filter(|key| !unresolved.contains_key(*key))
        .cloned()
        .collect();
    (violations, reclaimable)
}

/// One unresolvable anchor, unless the baseline still covers this occurrence.
fn push_anchor_violation(
    violations: &mut Vec<Violation>,
    line_no: usize,
    row_id: &str,
    key: &str,
    baseline: &BTreeMap<String, usize>,
    seen: usize,
    reason: &str,
) {
    let allowed = baseline.get(key).copied().unwrap_or(0);
    if seen <= allowed {
        return;
    }
    let tail = if allowed == 0 {
        format!("not recorded in {BASELINE_REL}")
    } else {
        format!("only {allowed} occurrence(s) recorded in {BASELINE_REL}")
    };
    violations.push((
        line_no,
        format!("row {row_id} anchor {key} does not resolve: {reason}; {tail}"),
    ));
}

/// True when a case-insensitive tracked hit exists: a spelling drift, not a
/// foreign citation. The message names the case, never a guessed directory.
fn anchored_at_ci_root(tracked: &BTreeSet<String>, path: &str) -> bool {
    tracked
        .iter()
        .any(|file| file.eq_ignore_ascii_case(path) && file != path)
}

/// Reads `xtask/ledger-baseline.json`: `{"unresolvable": {"path:lines": n}}`.
/// Dependency-free, like the lint baseline it mirrors; a missing file is the
/// empty baseline (strict), a malformed one is an error.
pub fn load_baseline(path: &std::path::Path) -> Result<BTreeMap<String, usize>, String> {
    let Ok(text) = fs::read_to_string(path) else {
        return Ok(BTreeMap::new());
    };
    let key_at = text
        .find("\"unresolvable\"")
        .ok_or("baseline has no \"unresolvable\" object")?;
    let open = key_at
        + text[key_at..]
            .find('{')
            .ok_or("baseline has no object after the key")?;
    let close = text[open..]
        .find('}')
        .ok_or("baseline object is unterminated")?;
    let body = &text[open + 1..open + close];
    let mut map = BTreeMap::new();
    let mut index = 0;
    while let Some(rel) = body[index..].find('"') {
        index += rel + 1;
        let rel = body[index..].find('"').ok_or("unterminated baseline key")?;
        let key = &body[index..index + rel];
        index += rel + 1;
        let digits_at = index
            + body[index..]
                .find(|c: char| c.is_ascii_digit())
                .ok_or("baseline key has no count")?;
        let mut end = digits_at;
        while body.as_bytes()[end].is_ascii_digit() {
            end += 1;
        }
        let gap = body[index..digits_at].replace([' ', '\n', '\r', '\t', ':'], "");
        if !gap.is_empty() {
            return Err(format!("baseline entry {key:?} is not \"anchor\": count"));
        }
        map.insert(
            key.to_string(),
            body[digits_at..end]
                .parse()
                .map_err(|_| format!("baseline count for {key:?} overflows usize"))?,
        );
        index = end;
    }
    Ok(map)
}

// ---- deferred target ordering (release-plan arm ②) --------------------------

/// One full semantic version: the numeric core plus its optional pre-release
/// identifiers. Build metadata is parsed away because precedence ignores it.
#[derive(Debug, Clone)]
struct Version {
    core: [u64; 3],
    pre: Option<Vec<String>>,
}

/// The release identity a `deferred` row must be later than, and the file that
/// said so, because a failing row has to name its own authority. `Cut` is arm
/// ②'s anchor; `Anchor` above already names a `path:line` citation.
pub struct Cut {
    version: Version,
    /// The spelling the manifest carries, kept for the violation text.
    text: String,
    source: &'static str,
}

/// Where the cut comes from: the studio line, which is what a ledger `target`
/// phrase names. `release.rs` owns this identity (`STUDIO_CARGO_TOML`) but its
/// reader is private, so the key is re-read instead of a version typed in.
const CUT_SOURCE: &str = "Cargo.toml [workspace.package] version";

fn studio_cut(root: &std::path::Path) -> Result<Cut, String> {
    let manifest =
        fs::read_to_string(root.join("Cargo.toml")).map_err(|err| format!("Cargo.toml: {err}"))?;
    let text = table_version(&manifest, "[workspace.package]")
        .ok_or("no version under [workspace.package] in Cargo.toml")?;
    let version = Version::parse(text)
        .ok_or_else(|| format!("{CUT_SOURCE} = {text:?} is not a full MAJOR.MINOR.PATCH"))?;
    Ok(Cut {
        version,
        text: text.to_owned(),
        source: CUT_SOURCE,
    })
}

/// The `version` assigned inside one manifest table — the key
/// `release.rs::table_version` reads for the studio line.
fn table_version<'a>(manifest: &'a str, table: &str) -> Option<&'a str> {
    let mut in_table = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_table = line == table;
            continue;
        }
        if in_table
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "version"
        {
            return Some(value.trim().trim_matches('"'));
        }
    }
    None
}

fn digits_end(bytes: &[u8], from: usize) -> usize {
    let mut index = from;
    while matches!(bytes.get(index), Some(byte) if byte.is_ascii_digit()) {
        index += 1;
    }
    index
}

/// The end of a dot-separated run of semver identifiers (alphanumerics and
/// hyphens), which is where a pre-release or build section stops.
fn ident_end(bytes: &[u8], from: usize) -> usize {
    let mut index = from;
    loop {
        let run = index;
        while matches!(bytes.get(index), Some(byte) if byte.is_ascii_alphanumeric() || byte == &b'-')
        {
            index += 1;
        }
        if index == run || bytes.get(index) != Some(&b'.') {
            return index;
        }
        index += 1;
    }
}

impl Version {
    /// The full version starting at `start`, with the index just past it. A run
    /// inside a longer dotted sequence (`1.2.3.4`) or a partial one (`1.0`)
    /// names no version; build metadata is read but never part of the identity.
    fn at(bytes: &[u8], start: usize) -> Option<(Version, usize)> {
        let mut index = start;
        let mut core = [0u64; 3];
        for (depth, slot) in core.iter_mut().enumerate() {
            let end = digits_end(bytes, index);
            if end == index {
                return None;
            }
            *slot = std::str::from_utf8(&bytes[index..end]).ok()?.parse().ok()?;
            index = end;
            if depth < 2 {
                if bytes.get(index) != Some(&b'.') {
                    return None;
                }
                index += 1;
            }
        }
        let mut pre = None;
        if bytes.get(index) == Some(&b'-') {
            let end = ident_end(bytes, index + 1);
            if end > index + 1 {
                let run = std::str::from_utf8(&bytes[index + 1..end]).ok()?;
                pre = Some(run.split('.').map(str::to_owned).collect());
            }
            index = end;
        }
        if bytes.get(index) == Some(&b'+') {
            index = ident_end(bytes, index + 1);
        }
        // A dot followed by a digit means this was a longer dotted run.
        if bytes.get(index) == Some(&b'.')
            && matches!(bytes.get(index + 1), Some(b) if b.is_ascii_digit())
        {
            return None;
        }
        Some((Version { core, pre }, index))
    }

    /// A whole-string version, as a manifest or a label spells one.
    fn parse(text: &str) -> Option<Version> {
        let bytes = text.as_bytes();
        let (version, end) = Version::at(bytes, 0)?;
        (end == bytes.len()).then_some(version)
    }
}

/// Semver 2.0 precedence: the numeric core, then a version with a pre-release
/// below the same version without one, then identifiers left to right with
/// numeric identifiers compared numerically — the step a string compare reads
/// backwards, because `alpha.10` sorts under `alpha.9` as text.
fn order(a: &Version, b: &Version) -> Ordering {
    let core = a
        .core
        .iter()
        .zip(b.core.iter())
        .map(|(left, right)| left.cmp(right))
        .find(|ord| ord.is_ne());
    if let Some(core) = core {
        return core;
    }
    match (&a.pre, &b.pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => {
            for (left, right) in x.iter().zip(y.iter()) {
                let ord = match (left.parse::<u64>(), right.parse::<u64>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => left.cmp(right),
                };
                if ord.is_ne() {
                    return ord;
                }
            }
            x.len().cmp(&y.len())
        }
    }
}

/// How the gate writes an identity in a violation.
fn label(version: &Version) -> String {
    let mut text = format!(
        "{}.{}.{}",
        version.core[0], version.core[1], version.core[2]
    );
    if let Some(pre) = &version.pre {
        text.push('-');
        text.push_str(&pre.join("."));
    }
    text
}

/// The phrase each `target` marker governs: the whole word, case-insensitively,
/// followed by whitespace, cut at the first `,`, `;` or `|`. A bare `targets` is
/// not a marker, and neither is the tail of another word.
fn target_phrases(evidence: &str) -> Vec<String> {
    let bytes = evidence.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let whole_word = index == 0
            || !matches!(bytes[index - 1], b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_');
        if whole_word
            && bytes[index..].len() >= 6
            && bytes[index..index + 6].eq_ignore_ascii_case(b"target")
            && matches!(bytes.get(index + 6), Some(byte) if byte.is_ascii_whitespace())
        {
            let from = index + 7;
            let cut = evidence[from..]
                .find([',', ';', '|'])
                .map_or(evidence.len(), |offset| from + offset);
            out.push(evidence[from..cut].trim().to_owned());
        }
        index += 1;
    }
    out
}

/// Every release identity one phrase names, deduplicated by precedence, so
/// `1.0.0` and `1.0.0+build.7` are the one identity semver says they are.
fn versions_in(text: &str) -> Vec<Version> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let starts_here = index == 0 || !matches!(bytes[index - 1], b'.' | b'0'..=b'9');
        if bytes[index].is_ascii_digit()
            && starts_here
            && let Some((version, end)) = Version::at(bytes, index)
        {
            if !out.iter().any(|seen| order(seen, &version).is_eq()) {
                out.push(version);
            }
            index = end;
            continue;
        }
        index += 1;
    }
    out
}

/// How a `deferred` row's Evidence fails arm ②, as the tail of
/// `deferred row <id> …`; `None` once it names exactly one full version that is
/// strictly later than the cut. Equal is a failure: the rule is *later*, and a
/// row naming the release it ships in is not deferred at all.
fn deferred_problem(evidence: &str, missing: bool, cut: &Cut) -> Option<String> {
    const NAMED: &str = "needs a reason and a target release (\"target <version>\") in Evidence";
    let stated = format!("{} from {}", cut.text, cut.source);
    if missing {
        return Some(NAMED.to_owned());
    }
    let phrases = target_phrases(evidence);
    if phrases.is_empty() {
        return Some(format!("{NAMED}: no `target` marker (cut {stated})"));
    }
    let mut found: Vec<Version> = Vec::new();
    for phrase in &phrases {
        for version in versions_in(phrase) {
            if !found.iter().any(|seen| order(seen, &version).is_eq()) {
                found.push(version);
            }
        }
    }
    if found.is_empty() {
        return Some(format!(
            "{NAMED}: the target phrase {:?} carries no full MAJOR.MINOR.PATCH \
             (cut {stated})",
            phrases[0]
        ));
    }
    if found.len() > 1 {
        let list = found.iter().map(label).collect::<Vec<_>>().join(", ");
        return Some(format!(
            "{NAMED}: the target phrase names {list}; one unambiguous identity is \
             ordered and a guess is refused (cut {stated})"
        ));
    }
    let target = &found[0];
    match order(target, &cut.version) {
        Ordering::Greater => None,
        side => Some(format!(
            "{NAMED}: target {} is {} the cut {stated}; a deferred row names a \
             release strictly later, ordered on raw version cores — build metadata \
             ignored, pre-release identifiers numeric, and the retired 1.0.x numbers \
             in release.rs are note-file stems, never targets",
            label(target),
            if side == Ordering::Equal {
                "equal to"
            } else {
                "earlier than"
            }
        )),
    }
}

/// Validates ledger markdown; returns all violations (empty = valid). `cut` is
/// the release identity every `deferred` row must name a successor to.
pub fn validate(md: &str, cut: &Cut) -> Vec<Violation> {
    let mut violations = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut header_seen = false;

    for (idx, line) in md.lines().enumerate() {
        let line_no = idx + 1;
        let Some(cells) = split_row(line) else {
            continue;
        };
        if !header_seen {
            if is_separator(&cells) {
                continue; // separator above the header (tolerated)
            }
            if cells.len() == HEADER.len() && cells.iter().zip(HEADER).all(|(cell, h)| cell == h) {
                header_seen = true;
            } else {
                violations.push((
                    line_no,
                    "table row before the ID/Area/Reference/Rust/Status/Evidence header".to_owned(),
                ));
            }
            continue;
        }
        if is_separator(&cells) {
            continue;
        }
        if cells.len() != HEADER.len() {
            violations.push((
                line_no,
                format!("row has {} cells, expected {}", cells.len(), HEADER.len()),
            ));
            continue;
        }
        let row = Row {
            line_no,
            cells: std::array::from_fn(|i| cells[i].clone()),
        };
        if !valid_id(row.id()) {
            violations.push((
                line_no,
                format!("invalid ID {} (expected e.g. CLI-001)", row.id()),
            ));
        }
        if !seen.insert(row.id().to_owned()) {
            violations.push((line_no, format!("duplicate ID {}", row.id())));
        }
        for (i, cell) in row.cells.iter().enumerate() {
            if cell.is_empty() {
                violations.push((line_no, format!("empty {} cell", HEADER[i])));
            }
        }
        let evidence = row.evidence();
        let evidence_missing = evidence.is_empty()
            || evidence.eq_ignore_ascii_case("pending")
            || evidence == "-"
            || evidence == "—";
        match row.status() {
            "todo" | "wip" => {}
            "done" => {
                if evidence_missing {
                    violations.push((
                        line_no,
                        format!(
                            "done row {} needs evidence (test name or command)",
                            row.id()
                        ),
                    ));
                }
            }
            "blocked" => {
                if evidence_missing {
                    violations.push((
                        line_no,
                        format!("blocked row {} needs a reason in Evidence", row.id()),
                    ));
                }
            }
            // A deferred row is knowingly out of the current release: it must
            // say why and which release picks it up, so "deferred" can never
            // become a quiet synonym for "forgotten". Arm ② orders that target
            // against the tree's own release identity.
            "deferred" => {
                if let Some(problem) = deferred_problem(evidence, evidence_missing, cut) {
                    violations.push((line_no, format!("deferred row {} {problem}", row.id())));
                }
            }
            "intentional-break" => {
                if !evidence.contains("docs/adr/") {
                    violations.push((
                        line_no,
                        format!(
                            "intentional-break row {} must link an ADR (docs/adr/...)",
                            row.id()
                        ),
                    ));
                }
            }
            other => violations.push((
                line_no,
                format!(
                    "unknown status {} (expected one of {})",
                    other,
                    STATUSES.join(", ")
                ),
            )),
        }
    }
    if !header_seen {
        violations.push((
            0,
            format!("ledger has no header row: | {} |", HEADER.join(" | ")),
        ));
    }
    violations
}

/// The tree git lists, exact case: a tracked set, not the filesystem, is what
/// can tell `Core/` from `core/` on NTFS (the #461 class, as in lint).
fn tracked_paths(root: &std::path::Path) -> Result<BTreeSet<String>, String> {
    let output = Command::new("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(root)
        .output()
        .map_err(|err| format!("git ls-files: {err}"))?;
    if !output.status.success() {
        return Err(format!("git ls-files: exited {}", output.status));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text
        .split('\0')
        .filter(|line| !line.is_empty() && root.join(line).exists())
        .map(str::to_string)
        .collect())
}

/// Runs the ledger gate against the repository ledger.
pub fn run(args: &[String]) -> ExitCode {
    match args {
        [] => {}
        [flag] if flag == "--check" => {}
        other => {
            eprintln!("xtask parity: unknown arguments: {}", other.join(" "));
            return ExitCode::from(2);
        }
    }
    let path: PathBuf = repo_root().join(LEDGER_REL);
    let md = match fs::read_to_string(&path) {
        Ok(md) => md,
        Err(err) => {
            eprintln!("xtask parity: cannot read {}: {err}", path.display());
            return ExitCode::FAILURE;
        }
    };
    let root = repo_root();
    let cut = match studio_cut(&root) {
        Ok(cut) => cut,
        Err(err) => {
            eprintln!("xtask parity: cannot read the deferred target cut: {err}");
            return ExitCode::from(2);
        }
    };
    let tracked = match tracked_paths(&root) {
        Ok(tracked) => tracked,
        Err(err) => {
            eprintln!("xtask parity: {err}");
            return ExitCode::from(2);
        }
    };
    let baseline = match load_baseline(&root.join(BASELINE_REL)) {
        Ok(baseline) => baseline,
        Err(err) => {
            eprintln!("xtask parity: {}: {err}", BASELINE_REL);
            return ExitCode::from(2);
        }
    };
    let mut line_cache: BTreeMap<String, Option<usize>> = BTreeMap::new();
    let mut violations = validate(&md, &cut);
    let (anchor_violations, reclaimable) = check_anchors(&md, &tracked, &baseline, &mut |file| {
        if let Some(seen) = line_cache.get(file) {
            return *seen;
        }
        let total = fs::read_to_string(root.join(file))
            .ok()
            .map(|data| data.matches('\n').count() + 1);
        line_cache.insert(file.to_string(), total);
        total
    });
    violations.extend(anchor_violations);
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for line in md.lines() {
        if let Some(cells) = split_row(line)
            && cells.len() == HEADER.len()
            && STATUSES.contains(&cells[4].as_str())
        {
            *counts.entry(cells[4].clone()).or_default() += 1;
        }
    }
    let total: usize = counts.values().sum();
    let summary = STATUSES
        .iter()
        .filter_map(|status| {
            counts
                .get(*status)
                .map(|count| format!("{status}: {count}"))
        })
        .collect::<Vec<_>>()
        .join(", ");
    if violations.is_empty() {
        println!("xtask parity: OK ({total} rows; {summary})");
        println!(
            "xtask parity: deferred targets ordered against {cut_source} = {cut_text}",
            cut_source = cut.source,
            cut_text = cut.text
        );
        if !baseline.is_empty() {
            let recorded: usize = baseline.values().sum();
            println!(
                "xtask parity: {recorded} unresolvable anchor occurrence(s) recorded in \
                 {BASELINE_REL}; {} no longer cited",
                reclaimable.len()
            );
        }
        ExitCode::SUCCESS
    } else {
        for (line_no, msg) in &violations {
            eprintln!("xtask parity: {}:{line_no}: {msg}", path.display());
        }
        eprintln!(
            "xtask parity: FAILED ({} violation(s) over {total} rows)",
            violations.len()
        );
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cut the shape-rule fixtures are ordered against. The arm-② cases
    /// below name their own through `deferred_against`.
    const CUT: &str = "1.0.0-alpha.9";

    fn cut(text: &str) -> Cut {
        Cut {
            version: Version::parse(text).expect("fixture cut is a full version"),
            text: text.to_owned(),
            source: CUT_SOURCE,
        }
    }

    /// The shape rules at `CUT`, so the pre-existing fixtures below keep reading
    /// as one-argument checks.
    fn validate(md: &str) -> Vec<Violation> {
        super::validate(md, &cut(CUT))
    }

    fn deferred_against(cut_text: &str, evidence: &str) -> Vec<Violation> {
        super::validate(&status_row("deferred", evidence), &cut(cut_text))
    }

    fn deferred(evidence: &str) -> Vec<Violation> {
        deferred_against(CUT, evidence)
    }

    const VALID: &str = concat!(
        "| ID | Area | Reference | Rust | Status | Evidence |\n",
        "|---|---|---|---|---|---|\n",
        "| CLI-001 | CLI | --version | reasonix-cli | done | tests/cli.rs |\n",
        "| CLI-002 | CLI | -v | reasonix-cli | todo | pending |\n",
    );

    #[test]
    fn valid_table_has_no_violations() {
        assert!(validate(VALID).is_empty());
    }

    #[test]
    fn header_must_come_first() {
        let md = concat!(
            "| CLI-001 | CLI | a | b | todo | pending |\n",
            "| ID | Area | Reference | Rust | Status | Evidence |\n",
        );
        assert!(validate(md).iter().any(|(line_no, _)| *line_no == 1));
    }

    #[test]
    fn missing_header_is_rejected() {
        let violations = validate("no tables here");
        assert!(
            violations
                .iter()
                .any(|(line_no, msg)| *line_no == 0 && msg.contains("header"))
        );
    }

    #[test]
    fn done_requires_real_evidence() {
        let md = VALID.replace("tests/cli.rs", "pending");
        assert!(
            validate(&md)
                .iter()
                .any(|(_, msg)| msg.contains("needs evidence"))
        );
    }

    #[test]
    fn blocked_requires_a_reason() {
        let md = concat!(
            "| ID | Area | Reference | Rust | Status | Evidence |\n",
            "|---|---|---|---|---|---|\n",
            "| X-001 | X | a | b | blocked | pending |\n",
        );
        assert!(
            validate(md)
                .iter()
                .any(|(_, msg)| msg.contains("needs a reason"))
        );
    }

    #[test]
    fn deferred_requires_a_reason_and_target() {
        let header = concat!(
            "| ID | Area | Reference | Rust | Status | Evidence |\n",
            "|---|---|---|---|---|---|\n",
        );
        let bare = format!("{header}| X-001 | X | a | b | deferred | pending |\n");
        assert!(
            validate(&bare)
                .iter()
                .any(|(_, msg)| msg.contains("target release"))
        );
        let no_target = format!(
            "{header}| X-001 | X | a | b | deferred | the platform update slice is absent |\n"
        );
        assert!(
            validate(&no_target)
                .iter()
                .any(|(_, msg)| msg.contains("no `target` marker"))
        );
        // The arm-② change, stated on the fixture that used to pass: the old
        // gate read the literal substring "target ", so 0.11.0 was enough.
        let earlier = format!(
            "{header}| X-001 | X | a | b | deferred | the platform update slice is absent; target 0.11.0 |\n"
        );
        assert!(
            validate(&earlier)
                .iter()
                .any(|(_, msg)| msg.contains("earlier than the cut 1.0.0-alpha.9"))
        );
        let complete = format!(
            "{header}| X-001 | X | a | b | deferred | the platform update slice is absent; target 1.1.0 |\n"
        );
        assert!(validate(&complete).is_empty());
    }

    #[test]
    fn a_target_must_be_strictly_later_than_the_cut() {
        assert!(deferred("the slice is absent; target 1.1.0").is_empty());
        let equal = deferred("the slice is absent; target 1.0.0-alpha.9");
        assert!(
            equal
                .iter()
                .any(|(_, msg)| msg.contains("is equal to the cut 1.0.0-alpha.9")),
            "{equal:?}"
        );
        let earlier = deferred("the slice is absent; target 0.9.0");
        assert!(
            earlier
                .iter()
                .any(|(_, msg)| msg.contains("is earlier than the cut")),
            "{earlier:?}"
        );
    }

    /// The whole reason the arm is written as precedence and not as text: a
    /// string compare puts `alpha.10` under `alpha.9`.
    #[test]
    fn pre_release_identifiers_order_numerically() {
        assert!("1.0.0-alpha.10" < "1.0.0-alpha.9");
        assert_eq!(
            order(
                &Version::parse("1.0.0-alpha.10").unwrap(),
                &Version::parse("1.0.0-alpha.9").unwrap(),
            ),
            Ordering::Greater
        );
        assert!(deferred("the slice is absent; target 1.0.0-alpha.10").is_empty());
        let earlier = deferred_against(
            "1.0.0-alpha.10",
            "the slice is absent; target 1.0.0-alpha.9",
        );
        assert!(
            earlier
                .iter()
                .any(|(_, msg)| msg.contains("is earlier than the cut")),
            "{earlier:?}"
        );
        // Running out of identifiers first is the lower one, and a version with
        // a pre-release sorts below the same version without one.
        assert!(deferred_against("1.0.0-alpha", "absent; target 1.0.0-alpha.1").is_empty());
        let stable = deferred_against("1.0.0", "absent; target 1.0.0-alpha.1");
        assert!(
            stable
                .iter()
                .any(|(_, msg)| msg.contains("is earlier than the cut")),
            "{stable:?}"
        );
    }

    #[test]
    fn an_unorderable_target_phrase_is_refused_not_guessed() {
        for evidence in [
            "absent; target next GA",
            "absent; target #703",
            "absent; target 2026-11-13",
            "absent; target 1.0",
            "absent; target 1.2.3.4",
        ] {
            let violations = deferred(evidence);
            assert!(
                violations
                    .iter()
                    .any(|(_, msg)| msg.contains("no full MAJOR.MINOR.PATCH")),
                "{evidence}: {violations:?}"
            );
        }
        let several = deferred("absent; target 1.0.0-alpha.10 or 1.2.0");
        assert!(
            several
                .iter()
                .any(|(_, msg)| msg.contains("names 1.0.0-alpha.10, 1.2.0")),
            "{several:?}"
        );
        let markers = deferred("absent; target 1.0.0-alpha.10, target 1.2.0");
        assert!(
            markers
                .iter()
                .any(|(_, msg)| msg.contains("names 1.0.0-alpha.10, 1.2.0")),
            "{markers:?}"
        );
    }

    #[test]
    fn the_target_marker_is_a_whole_word_in_any_case() {
        assert!(deferred("absent; Target 1.1.0").is_empty());
        assert!(deferred("absent; target\t1.1.0").is_empty());
        for evidence in ["absent; targets 1.1.0", "absent; mytarget 1.1.0"] {
            let violations = deferred(evidence);
            assert!(
                violations
                    .iter()
                    .any(|(_, msg)| msg.contains("no `target` marker")),
                "{evidence}: {violations:?}"
            );
        }
    }

    #[test]
    fn build_metadata_is_read_and_ignored_for_ordering() {
        assert!(deferred_against("1.0.0", "absent; target 1.0.1+build.7").is_empty());
        let equal = deferred_against("1.0.0", "absent; target 1.0.0+build.7");
        assert!(
            equal
                .iter()
                .any(|(_, msg)| msg.contains("is equal to the cut")),
            "{equal:?}"
        );
    }

    #[test]
    fn a_retired_number_in_a_target_is_ordered_as_written() {
        // `release.rs::RETIRED_NUMBERS` renumbers the 1.0.x NOTE STEMS to their
        // alpha twins. A ledger target names a release still to come, so the raw
        // core orders it; reading 1.0.0 as alpha.1 is the mistake the table's own
        // comment warns about.
        assert!(deferred("absent; target 1.0.1").is_empty());
        assert!(deferred("absent; target the studio 1.0.0 stable").is_empty());
        let named = deferred("absent; target 1.0.0-alpha.2");
        assert!(
            named
                .iter()
                .any(|(_, msg)| msg.contains("note-file stems, never targets")),
            "{named:?}"
        );
    }

    #[test]
    fn the_cut_is_read_from_the_tree_not_hand_typed() {
        let studio = studio_cut(&repo_root()).expect("Cargo.toml carries the studio line");
        assert_eq!(studio.text, env!("CARGO_PKG_VERSION"));
        assert_eq!(studio.source, CUT_SOURCE);
    }

    #[test]
    fn break_rows_need_adr_links() {
        let md = concat!(
            "| ID | Area | Reference | Rust | Status | Evidence |\n",
            "|---|---|---|---|---|---|\n",
            "| X-001 | X | a | b | intentional-break | decided in chat |\n",
        );
        assert!(validate(md).iter().any(|(_, msg)| msg.contains("ADR")));
    }

    #[test]
    fn duplicate_ids_are_rejected() {
        let md = concat!(
            "| ID | Area | Reference | Rust | Status | Evidence |\n",
            "|---|---|---|---|---|---|\n",
            "| X-001 | X | a | b | todo | pending |\n",
            "| X-001 | X | a | b | todo | pending |\n",
        );
        assert!(
            validate(md)
                .iter()
                .any(|(line_no, msg)| *line_no == 4 && msg.contains("duplicate"))
        );
    }

    #[test]
    fn unknown_status_is_rejected() {
        let md = concat!(
            "| ID | Area | Reference | Rust | Status | Evidence |\n",
            "|---|---|---|---|---|---|\n",
            "| X-001 | X | a | b | finished | pending |\n",
        );
        assert!(
            validate(md)
                .iter()
                .any(|(_, msg)| msg.contains("unknown status"))
        );
    }

    #[test]
    fn malformed_rows_are_rejected() {
        let md = concat!(
            "| ID | Area | Reference | Rust | Status |\n",
            "|---|---|---|---|---|\n",
        );
        assert!(validate(md).iter().any(|(line_no, _)| *line_no == 1));
    }

    #[test]
    fn empty_cells_are_rejected() {
        let md = concat!(
            "| ID | Area | Reference | Rust | Status | Evidence |\n",
            "|---|---|---|---|---|---|\n",
            "| X-001 | | a | b | todo | pending |\n",
        );
        assert!(
            validate(md)
                .iter()
                .any(|(_, msg)| msg.contains("empty Area"))
        );
    }

    #[test]
    fn ids_must_match_the_pattern() {
        assert!(valid_id("CLI-001"));
        assert!(valid_id("ROUTE-012"));
        assert!(valid_id("INFRA-001"));
        assert!(valid_id("CLI-001A"));
        assert!(!valid_id("cli-001"));
        assert!(!valid_id("CLI-"));
        assert!(!valid_id("CLI"));
        assert!(!valid_id("-001"));
        assert!(!valid_id("CLI-001-x"));
    }

    fn done_row(evidence: &str) -> String {
        format!(
            "| ID | Area | Reference | Rust | Status | Evidence |\n\
             |---|---|---|---|---|---|\n\
             | X-001 | X | a | b | done | {evidence} |\n"
        )
    }

    fn status_row(status: &str, evidence: &str) -> String {
        format!(
            "| ID | Area | Reference | Rust | Status | Evidence |\n\
             |---|---|---|---|---|---|\n\
             | X-001 | X | a | b | {status} | {evidence} |\n"
        )
    }

    fn anchor_env(files: &[(&str, usize)]) -> (BTreeSet<String>, BTreeMap<String, usize>) {
        let mut tracked = BTreeSet::new();
        let mut lines = BTreeMap::new();
        for (path, total) in files {
            tracked.insert((*path).to_string());
            lines.insert((*path).to_string(), *total);
        }
        (tracked, lines)
    }

    fn run_anchors(
        md: &str,
        files: &[(&str, usize)],
        baseline: &[(&str, usize)],
    ) -> (Vec<Violation>, Vec<String>) {
        let (tracked, lines) = anchor_env(files);
        let mut lines_of = move |path: &str| lines.get(path).copied();
        let baseline = baseline
            .iter()
            .map(|(key, count)| ((*key).to_string(), *count))
            .collect::<BTreeMap<String, usize>>();
        check_anchors(md, &tracked, &baseline, &mut lines_of)
    }

    #[test]
    fn a_resolvable_anchor_passes() {
        let (violations, reclaimable) = run_anchors(
            &done_row("`Core/x.rs:10-12` covers it"),
            &[("Core/x.rs", 100)],
            &[],
        );
        assert!(violations.is_empty(), "{violations:?}");
        assert!(reclaimable.is_empty());
    }

    #[test]
    fn a_missing_file_anchor_fails_named() {
        let (violations, _) = run_anchors(&done_row("see `Core/gone.rs:10`"), &[], &[]);
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].0, 3);
        assert!(violations[0].1.contains("row X-001 anchor Core/gone.rs:10"));
        assert!(violations[0].1.contains("absent from the tracked tree"));
        assert!(violations[0].1.contains(BASELINE_REL));
    }

    #[test]
    fn a_line_past_eof_fails_for_ranges_and_comma_lists() {
        let md = done_row(
            "`Core/x.rs:8-14` is past EOF, `Core/x.rs:9,12` past on the second number, \
             and `Core/x.rs:8-10` is not",
        );
        let (violations, _) = run_anchors(&md, &[("Core/x.rs", 10)], &[]);
        assert_eq!(violations.len(), 2, "{violations:?}");
        assert!(
            violations[0]
                .1
                .contains("line 14 is past the end of a 10-line file")
        );
        assert!(
            violations[1]
                .1
                .contains("line 12 is past the end of a 10-line file")
        );
    }

    #[test]
    fn a_row_without_an_anchor_is_left_to_the_evidence_rule() {
        // Phase-1 reading: most done rows cite test names or commands, not
        // paths; an absent anchor is not itself a violation.
        let (violations, _) = run_anchors(
            &done_row("tests/cli.rs names_cover_it, exit 0 on 2026-11-13"),
            &[],
            &[],
        );
        assert!(violations.is_empty(), "{violations:?}");
    }

    #[test]
    fn a_recorded_anchor_is_tolerated_until_its_count_is_exceeded() {
        let md = done_row("oracle `chat_model.go:53-65`")
            + &status_row("wip", "b")
            + &done_row("again `chat_model.go:53-65`");
        let (violations, _) = run_anchors(&md, &[], &[("chat_model.go:53-65", 1)]);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(violations[0].1.contains("only 1 occurrence(s) recorded"));
    }

    #[test]
    fn a_recorded_anchor_no_longer_cited_is_reported_reclaimable() {
        let (violations, reclaimable) = run_anchors(
            &done_row("`Core/x.rs:5`"),
            &[("Core/x.rs", 10)],
            &[("old/gone.go:1-2", 1)],
        );
        assert!(violations.is_empty(), "{violations:?}");
        assert_eq!(reclaimable, vec!["old/gone.go:1-2"]);
    }

    #[test]
    fn a_case_drift_anchor_fails_where_the_filesystem_would_pass_it() {
        let (violations, _) = run_anchors(
            &done_row("`core/crates/x.rs:5`"),
            &[("Core/crates/x.rs", 10)],
            &[],
        );
        assert_eq!(violations.len(), 1);
        assert!(
            violations[0]
                .1
                .contains("differs in case from a tracked path")
        );
    }

    #[test]
    fn todo_and_wip_rows_are_not_anchor_checked() {
        let (violations, _) = run_anchors(&status_row("wip", "`fake/gone.rs:9`"), &[], &[]);
        assert!(violations.is_empty(), "{violations:?}");
    }

    #[test]
    fn intentional_break_rows_are_checked_too() {
        let (violations, _) = run_anchors(
            &status_row("intentional-break", "`docs/adr/9.md:7`"),
            &[("docs/adr/9.md", 3)],
            &[],
        );
        assert_eq!(violations.len(), 1);
        assert!(violations[0].1.contains("past the end of a 3-line file"));
    }

    #[test]
    fn anchor_shape_rejects_non_line_forms() {
        let noise = "cargo build --workspace exit 0; v0.3.0 on 2026-11-13; \
                     lib.rs with no line; http://127.0.0.1:8787 and x.rs: end";
        assert!(scan_anchors(noise).is_empty(), "{:?}", scan_anchors(noise));
        let anchors = scan_anchors("see Core/x.rs:10-12,15 done");
        assert_eq!(anchors.len(), 1);
        assert_eq!(anchors[0].key, "Core/x.rs:10-12,15");
        assert_eq!(anchors[0].nums, vec![10, 12, 15]);
        assert_eq!(scan_anchors("./Core/x.rs:4")[0].key, "Core/x.rs:4");
    }

    #[test]
    fn baseline_parses_comma_bearing_keys_and_rejects_garbage() {
        let dir =
            std::env::temp_dir().join(format!("xtask-ledger-baseline-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let good = dir.join("ok.json");
        fs::write(
            &good,
            "{\n  \"unresolvable\": {\n    \"Core/x.rs:10,12\": 2,\n    \"a.go:3-9\": 1\n  }\n}\n",
        )
        .unwrap();
        let map = load_baseline(&good).unwrap();
        assert_eq!(map.get("Core/x.rs:10,12"), Some(&2));
        assert_eq!(map.get("a.go:3-9"), Some(&1));
        let bad = dir.join("bad.json");
        fs::write(&bad, "{ \"unresolvable\": { \"x.rs:1\" true } }").unwrap();
        assert!(load_baseline(&bad).is_err());
        assert!(load_baseline(&dir.join("absent.json")).unwrap().is_empty());
    }
}
