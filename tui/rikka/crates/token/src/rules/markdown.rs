use crate::cost::Cost;
use crate::rules::{code, prose};
use crate::scan::{Segment, SegmentKind};

pub(crate) fn looks_like(text: &str) -> bool {
    let mut score = 0;
    let mut seen_content = false;
    let mut lines = text.lines().take(40).peekable();

    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        if fence_marker(trimmed).is_some() {
            return true;
        }
        if heading(trimmed).is_some() {
            let strong = !seen_content && lines.peek().is_none_or(|next| next.trim().is_empty());
            score += if strong { 2 } else { 1 };
        }
        if list_marker(trimmed).is_some() || trimmed.starts_with("> ") {
            score += 1;
        }
        if trimmed.starts_with('|') && trimmed.matches('|').count() >= 2 {
            score += 1;
        }
        if trimmed.contains("](") {
            score += 1;
        }
        if trimmed.matches('`').count() >= 2 {
            score += 1;
        }
        seen_content = true;
    }

    score >= 2
}

pub(crate) fn estimate(text: &str) -> u64 {
    let mut cost = Cost::default();
    let mut fence: Option<char> = None;
    let mut code_block = String::new();

    for line in text.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let body = body.strip_suffix('\r').unwrap_or(body);
        let trimmed = body.trim_start();

        if let Some(marker) = fence {
            if trimmed.starts_with(marker) {
                cost.add(code::estimate(&code_block).saturating_mul(1000));
                code_block.clear();
                fence = None;
                cost.add(1000);
            } else {
                code_block.push_str(line);
            }
            continue;
        }

        if let Some(marker) = fence_marker(trimmed) {
            fence = Some(marker);
            cost.add(1000);
            continue;
        }

        cost.add(line_cost(body));
        if line.ends_with('\n') {
            cost.add(1000);
        }
    }

    if fence.is_some() || !code_block.is_empty() {
        cost.add(code::estimate(&code_block).saturating_mul(1000));
    }

    cost.finish(text.is_empty())
}

fn fence_marker(trimmed: &str) -> Option<char> {
    let marker = trimmed.chars().next()?;
    if !matches!(marker, '`' | '~') {
        return None;
    }
    let count = trimmed.chars().take_while(|ch| *ch == marker).count();
    (count >= 3).then_some(marker)
}

fn line_cost(body: &str) -> u64 {
    let trimmed = body.trim_start();
    let indent = body.len() - trimmed.len();
    let mut cost = indent_cost(&body[..indent]);

    if let Some((level, rest)) = heading(trimmed) {
        return cost
            .saturating_add(level.saturating_mul(1000))
            .saturating_add(inline_cost(rest));
    }
    if let Some((marker, rest)) = list_marker(trimmed) {
        return cost
            .saturating_add(marker)
            .saturating_add(inline_cost(rest));
    }
    if let Some(rest) = trimmed.strip_prefix("> ") {
        return cost.saturating_add(1000).saturating_add(inline_cost(rest));
    }
    if trimmed.starts_with('|') {
        cost = cost.saturating_add(inline_cost(body));
        cost = cost.saturating_add(
            (trimmed.chars().filter(|ch| *ch == '|').count() as u64).saturating_mul(1000),
        );
        return cost;
    }

    cost.saturating_add(inline_cost(body))
}

fn indent_cost(indent: &str) -> u64 {
    if indent.is_empty() {
        return 0;
    }
    prose::whitespace_cost(&Segment {
        kind: SegmentKind::Whitespace,
        text: indent,
        at_line_start: true,
    })
}

fn heading(text: &str) -> Option<(u64, &str)> {
    let level = text.chars().take_while(|ch| *ch == '#').count() as u64;
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &text[level as usize..];
    if rest.is_empty() {
        Some((level, rest))
    } else if let Some(rest) = rest.strip_prefix(' ') {
        Some((level, rest))
    } else {
        None
    }
}

fn list_marker(text: &str) -> Option<(u64, &str)> {
    for marker in ["- ", "* ", "+ "] {
        if let Some(rest) = text.strip_prefix(marker) {
            return Some((1000, rest));
        }
    }

    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0
        && text.as_bytes().get(digits) == Some(&b'.')
        && text.as_bytes().get(digits + 1) == Some(&b' ')
    {
        let number = &text[..digits];
        return Some((1000 + prose::number_cost(number), &text[digits + 2..]));
    }
    None
}

fn inline_cost(text: &str) -> u64 {
    let mut cost = if text.contains("](") { 1000u64 } else { 0 };
    let mut start = 0;
    while let Some(open) = text[start..].find('`') {
        let open = start + open;
        let Some(close_offset) = text[open + 1..].find('`') else {
            break;
        };
        let close = open + 1 + close_offset;
        cost = cost.saturating_add(prose::estimate(&text[start..open]).saturating_mul(1000));
        cost = cost.saturating_add(code::estimate(&text[open + 1..close]).saturating_mul(1000));
        cost = cost.saturating_add(2000);
        start = close + 1;
    }
    cost.saturating_add(prose::estimate(&text[start..]).saturating_mul(1000))
}

#[cfg(test)]
mod tests {
    use super::fence_marker;

    #[test]
    fn detects_fence_markers() {
        assert_eq!(fence_marker("```rust"), Some('`'));
        assert_eq!(fence_marker("~~~"), Some('~'));
        assert_eq!(fence_marker("``"), None);
    }
}
