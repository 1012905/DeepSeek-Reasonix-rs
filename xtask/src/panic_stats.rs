//! `cargo xtask panic-stats` — count `unwrap` / `expect` / `panic!` split
//! between production and test code.
//!
//! Test code is exempt from the B6 density gate: a test that cannot recover
//! on a setup failure is expected to fail loudly. The scanner skips files
//! under `tests/` and inline `#[cfg(test)] mod …` regions, the same split the
//! lint rules use. This is a report, not a gate; the numbers track whether
//! production failure surfaces stay on a propagated error path.

use std::fs;
use std::path::Path;
use std::process::ExitCode;

const RUST_PREFIXES: [&str; 4] = [
    "core/crates/",
    "core/apps/",
    "gui/apps/",
    "gui/desktop-tauri/src-tauri/",
];

#[derive(Default, Clone, Copy)]
struct Counts {
    unwrap: u32,
    expect: u32,
    panic: u32,
}

impl Counts {
    fn add(&mut self, other: Counts) {
        self.unwrap += other.unwrap;
        self.expect += other.expect;
        self.panic += other.panic;
    }

    fn total(&self) -> u32 {
        self.unwrap + self.expect + self.panic
    }
}

pub fn run(args: &[String]) -> ExitCode {
    let root = Path::new(".");
    let list = args.iter().any(|arg| arg == "--list");
    let Ok(files) = git_files(root) else {
        eprintln!("panic-stats: could not list files from git");
        return ExitCode::FAILURE;
    };

    let mut production = Counts::default();
    let mut tests = Counts::default();
    let mut production_files = 0u32;
    let mut test_files = 0u32;
    let mut locations: Vec<(String, usize, &'static str)> = Vec::new();

    for rel in files {
        if !rel.ends_with(".rs") || !RUST_PREFIXES.iter().any(|p| rel.starts_with(p)) {
            continue;
        }
        // Bench harnesses are neither shipped production code nor unit tests;
        // they are setup-heavy and their panics are not a density signal.
        if rel.contains("/benches/") || rel.contains("\\benches\\") {
            continue;
        }
        let Ok(text) = fs::read_to_string(root.join(&rel)) else {
            continue;
        };
        let normalized = text.replace("\r\n", "\n");
        let raw: Vec<&str> = normalized.split('\n').collect();
        let test_named = is_test_named(&rel);
        let (prod, test, prod_locations) = if test_named {
            let mut t = Counts::default();
            for line in &raw {
                t.add(count_line(line));
            }
            (Counts::default(), t, Vec::new())
        } else {
            let (p, t, loc) = count_file_locations(&rel, &raw);
            (p, t, loc)
        };
        production.add(prod);
        tests.add(test);
        locations.extend(prod_locations);
        if prod.total() > 0 {
            production_files += 1;
        }
        if test.total() > 0 {
            test_files += 1;
        }
    }

    if list {
        locations.sort();
        for (file, line, rule) in &locations {
            println!("{file}:{line}: {rule}");
        }
        return ExitCode::SUCCESS;
    }

    println!("production (excluding tests/ and #[cfg(test)] modules):");
    println!(
        "  unwrap {}  expect {}  panic! {}  total {} across {production_files} files",
        production.unwrap,
        production.expect,
        production.panic,
        production.total()
    );
    println!("test code:");
    println!(
        "  unwrap {}  expect {}  panic! {}  total {} across {test_files} files",
        tests.unwrap,
        tests.expect,
        tests.panic,
        tests.total()
    );
    ExitCode::SUCCESS
}

#[cfg(test)]
fn count_file(raw: &[&str]) -> (Counts, Counts) {
    let (prod, test, _) = count_file_locations("", raw);
    (prod, test)
}

/// A file that is wholly test code: under a `tests/` directory or named
/// `*_tests.rs` / `tests.rs`. Inline `#[cfg(test)] mod` regions are split
/// separately by [`count_file_locations`].
fn is_test_named(rel: &str) -> bool {
    if rel.contains("/tests/") || rel.contains("\\tests\\") {
        return true;
    }
    let file = rel.rsplit(['/', '\\']).next().unwrap_or(rel);
    file == "tests.rs" || file.ends_with("_tests.rs") || file.ends_with("_test.rs")
}

fn count_file_locations(
    rel: &str,
    raw: &[&str],
) -> (Counts, Counts, Vec<(String, usize, &'static str)>) {
    let mut prod = Counts::default();
    let mut test = Counts::default();
    let mut locations = Vec::new();
    let mut skip_until: Option<usize> = None;

    for (index, line) in raw.iter().enumerate() {
        if let Some(end) = skip_until {
            if index < end {
                continue;
            }
            skip_until = None;
        }
        let trimmed = line.trim();
        if trimmed.starts_with("#[cfg(test)]") || trimmed.starts_with("#![cfg(test)]") {
            let same_line_open = masked_open_count(line);
            if let Some(end) = brace_region_end(raw, index + 1, same_line_open) {
                for test_line in &raw[index + 1..end] {
                    test.add(count_line(test_line));
                }
                skip_until = Some(end);
                continue;
            }
        }
        let counts = count_line(line);
        prod.add(counts);
        if rel.is_empty() {
            continue;
        }
        let masked = mask(line);
        for (needle, rule) in [
            (".unwrap()", "unwrap"),
            (".expect(", "expect"),
            ("panic!(", "panic"),
        ] {
            if count_occurrences(&masked, needle) > 0 {
                locations.push((rel.to_string(), index + 1, rule));
            }
        }
    }
    (prod, test, locations)
}

fn count_line(line: &str) -> Counts {
    let masked = mask(line);
    Counts {
        unwrap: count_occurrences(&masked, ".unwrap()"),
        expect: count_occurrences(&masked, ".expect("),
        panic: count_occurrences(&masked, "panic!("),
    }
}

fn count_occurrences(haystack: &str, needle: &str) -> u32 {
    let mut count = 0u32;
    let mut from = 0;
    while let Some(at) = haystack[from..].find(needle) {
        count += 1;
        from += at + needle.len();
    }
    count
}

/// Mask strings, chars and line comments so literals cannot carry the counts.
fn mask(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    let mut in_string = false;
    let mut in_char = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_string || in_char => {
                out.push(' ');
                if let Some(next) = bytes.get(i + 1) {
                    out.push(if *next == b'\'' { '\'' } else { ' ' });
                }
                i += 2;
                continue;
            }
            b'"' if !in_char => {
                in_string = !in_string;
                out.push('"');
            }
            b'\'' if !in_string => {
                in_char = !in_char;
                out.push('\'');
            }
            b'/' if !in_string && !in_char && bytes.get(i + 1) == Some(&b'/') => break,
            // Anything inside a literal is blanked so a string or char cannot
            // spell a needle and inflate the production counts.
            _ if in_string || in_char => out.push(' '),
            other => out.push(other as char),
        }
        i += 1;
    }
    out
}

fn masked_open_count(line: &str) -> isize {
    let masked = mask(line);
    masked.bytes().filter(|b| *b == b'{').count() as isize
        - masked.bytes().filter(|b| *b == b'}').count() as isize
}

fn brace_region_end(raw: &[&str], start_hint: usize, seed: isize) -> Option<usize> {
    let mut depth = seed;
    let mut opened = seed > 0;
    for (index, line) in raw.iter().enumerate().skip(start_hint) {
        let masked = mask(line);
        let open = masked.bytes().filter(|b| *b == b'{').count();
        let close = masked.bytes().filter(|b| *b == b'}').count();
        depth += open as isize - close as isize;
        if open > 0 {
            opened = true;
        }
        if opened && depth <= 0 {
            return Some(index + 1);
        }
    }
    None
}

fn git_files(root: &Path) -> Result<Vec<String>, String> {
    let output = std::process::Command::new("git")
        .args(["ls-files", "--cached", "--others", "--exclude-standard"])
        .current_dir(root)
        .output()
        .map_err(|err| format!("git ls-files: {err}"))?;
    if !output.status.success() {
        return Err("git ls-files exited non-zero".to_string());
    }
    let text = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    Ok(text
        .trim()
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwrap_or_is_not_counted_as_unwrap() {
        let counts = count_line("let x = v.unwrap_or_default();");
        assert_eq!(counts.unwrap, 0);
        assert_eq!(counts.expect, 0);
    }

    #[test]
    fn production_and_cfg_test_regions_split() {
        let raw = [
            "fn prod() {",
            "    let a = x.unwrap();",
            "    let b = y.expect(\"host\");",
            "}",
            "#[cfg(test)]",
            "mod tests {",
            "    fn t() {",
            "        let c = z.unwrap();",
            "        panic!(\"setup\");",
            "    }",
            "}",
        ];
        let (prod, test) = count_file(&raw);
        assert_eq!(prod.unwrap, 1);
        assert_eq!(prod.expect, 1);
        assert_eq!(test.unwrap, 1);
        assert_eq!(test.panic, 1);
    }

    #[test]
    fn strings_and_comments_do_not_count() {
        let counts = count_line("let s = \".unwrap()\"; // .expect(\"x\")");
        assert_eq!(counts.unwrap, 0);
        assert_eq!(counts.expect, 0);
    }
}
