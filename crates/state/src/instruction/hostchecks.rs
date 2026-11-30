use std::path::PathBuf;

use super::Document;

pub const HOST_CHECKS_HEADING: &str = "Reasonix host checks";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifyCheck {
    pub command: String,
    pub source_path: PathBuf,
    pub line: usize,
}

pub fn extract_host_checks(documents: &[Document]) -> Vec<VerifyCheck> {
    let mut seen = std::collections::HashSet::new();
    let mut checks = Vec::new();
    for_each_host_check_line(documents, |line, document, index| {
        let Some(command) = prefixed_bullet(line, "verify:") else {
            return;
        };
        if !seen.insert(command.to_owned()) {
            return;
        }
        checks.push(VerifyCheck {
            command: command.to_owned(),
            source_path: document.path.clone(),
            line: index + 1,
        });
    });
    checks
}

pub fn extract_sensitive_paths(documents: &[Document]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut globs = Vec::new();
    for_each_host_check_line(documents, |line, _, _| {
        let Some(glob) = prefixed_bullet(line, "sensitive:") else {
            return;
        };
        if seen.insert(glob.to_owned()) {
            globs.push(glob.to_owned());
        }
    });
    globs
}

fn for_each_host_check_line(documents: &[Document], mut visit: impl FnMut(&str, &Document, usize)) {
    for document in documents {
        let mut in_section = false;
        for (index, raw) in document.body.split('\n').enumerate() {
            let line = raw.trim_end_matches('\r');
            if let Some(heading) = markdown_heading(line) {
                in_section = heading.eq_ignore_ascii_case(HOST_CHECKS_HEADING);
                continue;
            }
            if in_section {
                visit(line, document, index);
            }
        }
    }
}

fn markdown_heading(line: &str) -> Option<&str> {
    let line = line.trim();
    let mut length = 0;
    for byte in line.bytes() {
        if byte != b'#' {
            break;
        }
        length += 1;
    }
    if length == 0 || line.as_bytes().get(length) != Some(&b' ') {
        return None;
    }
    let heading = line[length + 1..].trim().trim_end_matches('#').trim();
    (!heading.is_empty()).then_some(heading)
}

fn prefixed_bullet<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    let line = line.trim();
    let body = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))?;
    let body = body.trim();
    if !body
        .get(..prefix.len())
        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(prefix))
    {
        return None;
    }
    let value = body[prefix.len()..].trim();
    (!value.is_empty()).then_some(value)
}
