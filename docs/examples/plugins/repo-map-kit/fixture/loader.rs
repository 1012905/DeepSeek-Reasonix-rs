// Example fixture source for the repo-map exercise. Read this file alongside
// `NOTES.md`: the note deliberately disagrees with what the code does.

/// Split `text` into non-blank, trimmed lines, preserving order.
pub fn load_lines(text: &str) -> Vec<String> {
    text.split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}
