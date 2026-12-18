use crate::Content;
use crate::rules::{code, diff, json, log, markdown};

pub(crate) fn classify(text: &str) -> Content {
    if text.trim().is_empty() {
        return Content::Prose;
    }

    let head = head(text);
    if diff::looks_like(head) {
        Content::Diff
    } else if json::looks_like(text) {
        Content::Json
    } else if markdown::looks_like(head) {
        Content::Markdown
    } else if log::looks_like(head) {
        Content::Log
    } else if code::looks_like(head) {
        Content::Code
    } else {
        Content::Prose
    }
}

fn head(text: &str) -> &str {
    const LIMIT: usize = 8192;
    if text.len() <= LIMIT {
        return text;
    }
    let mut end = LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
