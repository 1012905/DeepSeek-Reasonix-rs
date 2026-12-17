//! Mermaid → Unicode box-drawing text via `mermaid-text`.

use unicode_width::UnicodeWidthChar;

use crate::mermaid::MERMAID_MAX_SOURCE_CHARS;
use crate::{Artwork, MediaError, MediaErrorKind, MediaStyle, StyledLine, error_code};

pub fn artwork(source: &str, width: u16) -> Result<Artwork, MediaError> {
    let source = source.trim();
    if source.is_empty() {
        return Err(unsupported(error_code::DIAGRAM_EMPTY));
    }
    if source.chars().count() > MERMAID_MAX_SOURCE_CHARS {
        return Err(unsupported(error_code::DIAGRAM_SOURCE_TOO_LONG));
    }
    let width = usize::from(width.max(1));
    let rendered = mermaid_text::render_with_width(source, Some(width)).map_err(convert)?;
    let rendered = rendered.trim_end();
    if rendered.is_empty() {
        return Err(unsupported(error_code::DIAGRAM_EMPTY_CONTENT));
    }

    let mut lines = Vec::new();
    for line in rendered.lines() {
        // 横向裁剪已在行尾留下省略号；文本路径不限制纵向行数
        let (line, _) = clip_line(line.trim_end(), width);
        lines.push(StyledLine {
            text: line,
            style: MediaStyle::default(),
        });
    }
    Ok(Artwork::Lines(lines))
}

fn convert(error: mermaid_text::Error) -> MediaError {
    match error {
        mermaid_text::Error::EmptyInput => unsupported(error_code::DIAGRAM_EMPTY),
        mermaid_text::Error::UnsupportedDiagram(kind) => MediaError::new(
            MediaErrorKind::Unsupported,
            error_code::DIAGRAM_UNSUPPORTED_TYPE,
        )
        .with_detail(kind),
        mermaid_text::Error::ParseError(message) => {
            MediaError::new(MediaErrorKind::Parse, error_code::DIAGRAM_PARSE).with_detail(message)
        }
        mermaid_text::Error::TooWide { requested, actual } => {
            MediaError::new(MediaErrorKind::Budget, error_code::DIAGRAM_TOO_WIDE)
                .with_detail(format!("{actual} > {requested}"))
        }
    }
}

fn unsupported(code: &'static str) -> MediaError {
    MediaError::new(MediaErrorKind::Unsupported, code)
}

/// Clip a rendered line to the column budget, preserving wide glyphs.
fn clip_line(line: &str, width: usize) -> (String, bool) {
    if unicode_width::UnicodeWidthStr::width(line) <= width {
        return (line.to_owned(), false);
    }
    let budget = width.saturating_sub(1);
    let mut out = String::new();
    let mut used = 0usize;
    for ch in line.chars() {
        let ch_width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + ch_width > budget {
            break;
        }
        out.push(ch);
        used = used.saturating_add(ch_width);
    }
    out.push('…');
    (out, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flowchart_text_contains_nodes() {
        let Artwork::Lines(lines) = artwork("flowchart LR\n  A[Start] --> B[End]", 60).unwrap()
        else {
            panic!("text path must produce lines");
        };
        let text = lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Start"), "{text}");
        assert!(text.contains("End"), "{text}");
    }

    #[test]
    fn overwide_lines_are_clipped_with_an_ellipsis() {
        let (line, clipped) = clip_line("abcdef", 4);
        assert!(clipped);
        assert_eq!(line, "abc…");
    }

    #[test]
    fn clipped_lines_keep_the_last_row() {
        let Artwork::Lines(lines) =
            artwork("sequenceDiagram\n  Alice->>Bob: Hello there", 20).unwrap()
        else {
            panic!("text path must produce lines");
        };
        assert!(lines.len() > 1);
        assert!(lines.iter().any(|line| line.text.ends_with('…')));
        assert_ne!(lines.last().unwrap().text, "…", "{lines:#?}");
    }

    #[test]
    fn text_path_keeps_all_rows() {
        let mut source =
            String::from("gantt\n  title Plan\n  dateFormat YYYY-MM-DD\n  section S\n");
        for index in 0..60 {
            source.push_str(&format!("  Task {index} :t{index}, 2024-01-01, 1d\n"));
        }
        let Artwork::Lines(lines) = artwork(&source, 80).unwrap() else {
            panic!("text path must produce lines");
        };
        assert!(lines.len() > 52);
        assert!(!lines.iter().any(|line| line.text == "…"));
    }

    #[test]
    fn unknown_diagrams_report_engine_errors() {
        let error = artwork("not-diagram\n  nonsense", 40).unwrap_err();
        assert_eq!(error.kind, MediaErrorKind::Unsupported);
    }
}
