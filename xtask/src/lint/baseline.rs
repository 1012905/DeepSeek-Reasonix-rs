//! The ratchet: recorded debt is tolerated, new debt fails, and a budget is
//! raised only when the caller asks for it by name.
//!
//! The file is a small, stable JSON document (`xtask/lint-baseline.json`), read
//! and written without a dependency so the gate runner stays cheap to build.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use super::{Finding, RULES};

#[derive(Clone, Default)]
pub struct Baseline {
    /// Repo-wide ceiling per rule, in weighted units.
    pub limits: BTreeMap<String, u32>,
    /// Per-file, per-rule budget.
    pub files: BTreeMap<String, BTreeMap<String, u32>>,
}

#[derive(Clone)]
pub struct Overrun {
    pub file: String,
    pub rule: String,
    pub count: u32,
    pub allowed: u32,
}

impl std::fmt::Display for Overrun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.file.is_empty() {
            write!(
                f,
                "repo total for {} is {}, above the {} ceiling",
                self.rule, self.count, self.allowed
            )
        } else {
            write!(
                f,
                "{}: {} is {} over its {} budget",
                self.file, self.rule, self.count, self.allowed
            )
        }
    }
}

impl Baseline {
    pub fn load(path: &Path) -> Result<Baseline, String> {
        let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
        let value = parse_json(&text)?;
        let object = match value {
            Value::Obj(map) => map,
            _ => return Err("baseline is not a JSON object".to_string()),
        };
        let mut baseline = Baseline::default();
        if let Some(Value::Obj(limits)) = object.get("limits") {
            for (rule, value) in limits {
                baseline.limits.insert(rule.clone(), value.as_u32()?);
            }
        }
        if let Some(Value::Obj(files)) = object.get("files") {
            for (file, value) in files {
                let Value::Obj(rules) = value else {
                    return Err(format!("files[{file}] is not an object"));
                };
                let mut per_rule = BTreeMap::new();
                for (rule, value) in rules {
                    per_rule.insert(rule.clone(), value.as_u32()?);
                }
                baseline.files.insert(file.clone(), per_rule);
            }
        }
        Ok(baseline)
    }

    pub fn from_findings(findings: &[Finding]) -> Baseline {
        let mut baseline = Baseline::default();
        for rule in RULES {
            baseline.limits.insert((*rule).to_string(), 0);
        }
        for finding in findings {
            *baseline.limits.entry(finding.rule.to_string()).or_insert(0) += finding.weight;
            *baseline
                .files
                .entry(finding.file.clone())
                .or_default()
                .entry(finding.rule.to_string())
                .or_insert(0) += finding.weight;
        }
        baseline
    }

    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        let mut out = String::from("{\n  \"limits\": {\n");
        let mut first = true;
        for (rule, value) in &self.limits {
            if !first {
                out.push_str(",\n");
            }
            first = false;
            out.push_str(&format!("    {}: {}", quote(rule), value));
        }
        out.push_str("\n  },\n  \"files\": {\n");
        let mut first_file = true;
        for (file, rules) in &self.files {
            if !first_file {
                out.push_str(",\n");
            }
            first_file = false;
            out.push_str(&format!("    {}: {{\n", quote(file)));
            let mut first_rule = true;
            for (rule, value) in rules {
                if !first_rule {
                    out.push_str(",\n");
                }
                first_rule = false;
                out.push_str(&format!("      {}: {}", quote(rule), value));
            }
            out.push_str("\n    }");
        }
        out.push_str("\n  }\n}\n");
        fs::write(path, out)
    }

    /// `over` is the findings that stand above a budget; `overruns` names each
    /// budget they stand above.
    pub fn exceeded(&self, findings: &[Finding]) -> (Vec<Finding>, Vec<Overrun>) {
        let mut counts: BTreeMap<&str, BTreeMap<&str, u32>> = BTreeMap::new();
        let mut totals: BTreeMap<&str, u32> = BTreeMap::new();
        for finding in findings {
            *counts
                .entry(finding.file.as_str())
                .or_default()
                .entry(finding.rule)
                .or_insert(0) += finding.weight;
            *totals.entry(finding.rule).or_insert(0) += finding.weight;
        }

        let mut overruns = Vec::new();
        for (file, rules) in &counts {
            for (rule, count) in rules {
                let allowed = self
                    .files
                    .get(*file)
                    .and_then(|per_rule| per_rule.get(*rule))
                    .copied()
                    .unwrap_or(0);
                if *count > allowed {
                    overruns.push(Overrun {
                        file: (*file).to_string(),
                        rule: (*rule).to_string(),
                        count: *count,
                        allowed,
                    });
                }
            }
        }
        for (rule, count) in &totals {
            let allowed = self.limits.get(*rule).copied().unwrap_or(0);
            if *count > allowed {
                overruns.push(Overrun {
                    file: String::new(),
                    rule: (*rule).to_string(),
                    count: *count,
                    allowed,
                });
            }
        }

        let shown: Vec<Finding> = findings
            .iter()
            .filter(|finding| {
                let allowed = self
                    .files
                    .get(&finding.file)
                    .and_then(|per_rule| per_rule.get(finding.rule))
                    .copied()
                    .unwrap_or(0);
                let count = counts
                    .get(finding.file.as_str())
                    .and_then(|per_rule| per_rule.get(finding.rule))
                    .copied()
                    .unwrap_or(0);
                count > allowed
            })
            .cloned()
            .collect();
        (shown, overruns)
    }
}

/// Budgets the new baseline would raise, sorted. Tightening needs no ceremony;
/// raising one carries debt forward and has to be asked for.
pub fn widenings(previous: &Baseline, next: &Baseline) -> Vec<String> {
    let mut out = Vec::new();
    for (rule, want) in &next.limits {
        if let Some(had) = previous.limits.get(rule).filter(|had| want > *had) {
            out.push(format!("ceiling {rule}: {had} -> {want}"));
        }
    }
    for (file, rules) in &next.files {
        for (rule, want) in rules {
            let had = previous
                .files
                .get(file)
                .and_then(|per_rule| per_rule.get(rule))
                .copied()
                .unwrap_or(0);
            if *want > had {
                out.push(format!("{file}: {rule} {had} -> {want}"));
            }
        }
    }
    out.sort();
    out
}

/// Budget the tree no longer needs: debt paid down since the last `--update`.
pub fn reclaimable(previous: &Baseline, findings: &[Finding]) -> BTreeMap<String, u32> {
    let mut actual: BTreeMap<&str, u32> = BTreeMap::new();
    for finding in findings {
        *actual.entry(finding.rule).or_insert(0) += finding.weight;
    }
    let mut out = BTreeMap::new();
    for (rule, had) in &previous.limits {
        let used = actual.get(rule.as_str()).copied().unwrap_or(0);
        if *had > used {
            out.insert(rule.clone(), had - used);
        }
    }
    out
}

pub fn count_files(findings: &[Finding]) -> usize {
    let mut seen: Vec<&str> = findings.iter().map(|f| f.file.as_str()).collect();
    seen.sort_unstable();
    seen.dedup();
    seen.len()
}

enum Value {
    Obj(BTreeMap<String, Value>),
    Num(u32),
}

impl Value {
    fn as_u32(&self) -> Result<u32, String> {
        match self {
            Value::Num(value) => Ok(*value),
            _ => Err("baseline value is not a number".to_string()),
        }
    }
}

fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn parse_json(text: &str) -> Result<Value, String> {
    let mut parser = Parser {
        bytes: text.as_bytes(),
        pos: 0,
    };
    parser.skip_whitespace();
    let value = parser.value()?;
    parser.skip_whitespace();
    if parser.pos != parser.bytes.len() {
        return Err("trailing data after the baseline object".to_string());
    }
    Ok(value)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn skip_whitespace(&mut self) {
        while let Some(byte) = self.bytes.get(self.pos) {
            if matches!(byte, b' ' | b'\t' | b'\n' | b'\r') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn value(&mut self) -> Result<Value, String> {
        match self.bytes.get(self.pos) {
            Some(b'{') => self.object(),
            Some(b'"') => Err(format!(
                "baseline values are numbers; found a string at offset {}",
                self.pos
            )),
            Some(byte) if byte.is_ascii_digit() => self.number(),
            _ => Err(format!("unexpected byte at offset {}", self.pos)),
        }
    }

    fn object(&mut self) -> Result<Value, String> {
        self.pos += 1;
        let mut map = BTreeMap::new();
        self.skip_whitespace();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(Value::Obj(map));
        }
        loop {
            self.skip_whitespace();
            let key = self.string()?;
            self.skip_whitespace();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(format!("expected ':' at offset {}", self.pos));
            }
            self.pos += 1;
            self.skip_whitespace();
            let value = self.value()?;
            map.insert(key, value);
            self.skip_whitespace();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Value::Obj(map));
                }
                _ => return Err(format!("expected ',' or '}}' at offset {}", self.pos)),
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err(format!("expected '\"' at offset {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        loop {
            match self.bytes.get(self.pos) {
                None => return Err("unterminated string".to_string()),
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.pos += 1;
                    match self.bytes.get(self.pos) {
                        Some(b'"') => out.push('"'),
                        Some(b'\\') => out.push('\\'),
                        Some(b'/') => out.push('/'),
                        Some(b'n') => out.push('\n'),
                        Some(b'r') => out.push('\r'),
                        Some(b't') => out.push('\t'),
                        other => {
                            return Err(format!(
                                "unsupported escape {other:?} at offset {}",
                                self.pos
                            ));
                        }
                    }
                    self.pos += 1;
                }
                Some(_) => {
                    let rest = std::str::from_utf8(&self.bytes[self.pos..])
                        .map_err(|err| err.to_string())?;
                    let ch = rest.chars().next().ok_or("empty string body")?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
    }

    fn number(&mut self) -> Result<Value, String> {
        let start = self.pos;
        while let Some(byte) = self.bytes.get(self.pos) {
            if byte.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        let digits =
            std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|e| e.to_string())?;
        digits
            .parse::<u32>()
            .map(Value::Num)
            .map_err(|err| err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(file: &str, rule: &'static str, weight: u32) -> Finding {
        Finding {
            file: file.to_string(),
            line: 1,
            rule,
            message: String::new(),
            weight,
        }
    }

    #[test]
    fn a_round_trip_preserves_every_recorded_budget() {
        let baseline = Baseline::from_findings(&[
            finding("a.css", "css-important", 3),
            finding("b.md", "doc-prose", 2),
        ]);
        let dir = std::env::temp_dir().join("xtask-lint-roundtrip");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("baseline.json");
        baseline.write(&path).unwrap();
        let loaded = Baseline::load(&path).unwrap();
        fs::remove_dir_all(&dir).ok();

        assert_eq!(loaded.limits.get("css-important"), Some(&3));
        assert_eq!(loaded.limits.get("doc-prose"), Some(&2));
        assert_eq!(loaded.limits.get("codeowners"), Some(&0));
        assert_eq!(
            loaded
                .files
                .get("a.css")
                .and_then(|r| r.get("css-important")),
            Some(&3)
        );
    }

    #[test]
    fn debt_above_the_recorded_budget_is_an_overrun_per_file_and_per_rule() {
        let baseline = Baseline::from_findings(&[finding("a.css", "css-important", 1)]);
        let findings = vec![
            finding("a.css", "css-important", 2),
            finding("b.css", "css-important", 1),
        ];
        let (shown, overruns) = baseline.exceeded(&findings);
        assert_eq!(shown.len(), 2);
        assert!(overruns.iter().any(|o| o.file == "a.css" && o.count == 2));
        assert!(
            overruns
                .iter()
                .any(|o| o.file.is_empty() && o.rule == "css-important" && o.count == 3)
        );
    }

    #[test]
    fn raising_a_ceiling_is_named_and_lowering_one_is_silent() {
        let previous = Baseline::from_findings(&[finding("a.css", "css-important", 2)]);
        let raised = Baseline::from_findings(&[finding("a.css", "css-important", 3)]);
        assert_eq!(widenings(&previous, &raised).len(), 2);
        let lowered = Baseline::from_findings(&[]);
        assert!(widenings(&previous, &lowered).is_empty());
    }

    #[test]
    fn unpaid_budget_is_reported_as_reclaimable() {
        let previous = Baseline::from_findings(&[finding("a.css", "css-important", 5)]);
        let slack = reclaimable(&previous, &[finding("a.css", "css-important", 2)]);
        assert_eq!(slack.get("css-important"), Some(&3));
    }
}
