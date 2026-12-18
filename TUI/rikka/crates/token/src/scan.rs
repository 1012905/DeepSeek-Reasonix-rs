use crate::rules::dense;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SegmentKind {
    Word,
    Number,
    Whitespace,
    Punct,
    Cjk,
    Emoji,
    Dense,
    Other,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Segment<'a> {
    pub(crate) kind: SegmentKind,
    pub(crate) text: &'a str,
    pub(crate) at_line_start: bool,
}

pub(crate) fn scan(text: &str, mut visit: impl FnMut(Segment<'_>)) {
    if text.is_ascii() {
        scan_ascii(text, &mut visit);
        return;
    }

    let mut iter = text.char_indices().peekable();
    let mut at_line_start = true;
    while let Some((start, ch)) = iter.next() {
        if (ch.is_ascii_alphanumeric() || matches!(ch, '/' | '\\' | '%' | '#'))
            && let Some(end) = dense::match_end(text, start)
        {
            while let Some(&(next_start, _)) = iter.peek() {
                if next_start < end {
                    iter.next();
                } else {
                    break;
                }
            }
            let segment = Segment {
                kind: SegmentKind::Dense,
                text: &text[start..end],
                at_line_start,
            };
            at_line_start = false;
            visit(segment);
            continue;
        }

        let kind = classify(ch);
        let mut end = start + ch.len_utf8();
        while let Some(&(next_start, next)) = iter.peek() {
            if continues(kind, next) {
                iter.next();
                end = next_start + next.len_utf8();
            } else {
                break;
            }
        }
        let segment = Segment {
            kind,
            text: &text[start..end],
            at_line_start,
        };
        if kind == SegmentKind::Whitespace {
            if segment.text.contains('\n') || segment.text.contains('\r') {
                at_line_start = true;
            }
        } else {
            at_line_start = false;
        }
        visit(segment);
    }
}

/// ASCII fast path: byte indexing avoids decoding a `char` for every byte on
/// the common path, while preserving the same segment boundaries.
fn scan_ascii(text: &str, visit: &mut impl FnMut(Segment<'_>)) {
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut at_line_start = true;
    while start < bytes.len() {
        let first = bytes[start];
        if (first.is_ascii_alphanumeric() || matches!(first, b'/' | b'\\' | b'%' | b'#'))
            && let Some(end) = dense::match_end(text, start)
        {
            visit(Segment {
                kind: SegmentKind::Dense,
                text: &text[start..end],
                at_line_start,
            });
            at_line_start = false;
            start = end;
            continue;
        }

        let kind = ascii_kind(first);
        let mut end = start + 1;
        match kind {
            SegmentKind::Word => {
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                {
                    end += 1;
                }
            }
            SegmentKind::Number => {
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
            }
            SegmentKind::Whitespace => {
                while end < bytes.len() && is_ascii_space(bytes[end]) {
                    end += 1;
                }
            }
            SegmentKind::Punct => {
                while end < bytes.len() && bytes[end].is_ascii_punctuation() && bytes[end] != b'_' {
                    end += 1;
                }
            }
            SegmentKind::Other => {
                while end < bytes.len()
                    && !bytes[end].is_ascii_whitespace()
                    && !bytes[end].is_ascii_alphanumeric()
                    && bytes[end] != b'_'
                    && !bytes[end].is_ascii_punctuation()
                {
                    end += 1;
                }
            }
            SegmentKind::Cjk | SegmentKind::Emoji | SegmentKind::Dense => {}
        }
        let segment = Segment {
            kind,
            text: &text[start..end],
            at_line_start,
        };
        if kind == SegmentKind::Whitespace {
            if segment.text.contains('\n') || segment.text.contains('\r') {
                at_line_start = true;
            }
        } else {
            at_line_start = false;
        }
        visit(segment);
        start = end;
    }
}

/// ASCII 空白判定。`u8::is_ascii_whitespace` 不含垂直制表符，而
/// `char::is_whitespace` 含；补上它，快路径的切分才与通用路径一致
fn is_ascii_space(byte: u8) -> bool {
    byte.is_ascii_whitespace() || byte == b'\x0b'
}

fn ascii_kind(byte: u8) -> SegmentKind {
    if is_ascii_space(byte) {
        SegmentKind::Whitespace
    } else if byte.is_ascii_alphabetic() || byte == b'_' {
        SegmentKind::Word
    } else if byte.is_ascii_digit() {
        SegmentKind::Number
    } else if byte.is_ascii_punctuation() {
        SegmentKind::Punct
    } else {
        SegmentKind::Other
    }
}

/// 一个字符能否并入当前段
///
/// 判定复用 `classify`，段的切分与种类判定只此一处，不会分叉：空白优先，
/// 因此 `U+3000` 这种既在 CJK 区又算空白的字符不会并进汉字段。
/// 标识符里的数字跟着词走（`get2` 不分段），是唯一例外
fn continues(kind: SegmentKind, ch: char) -> bool {
    if kind == SegmentKind::Word && ch.is_ascii_digit() {
        return true;
    }
    classify(ch) == kind
}

fn classify(ch: char) -> SegmentKind {
    if is_emoji(ch) {
        SegmentKind::Emoji
    } else if ch.is_whitespace() {
        SegmentKind::Whitespace
    } else if is_cjk(ch) {
        SegmentKind::Cjk
    } else if is_word_char(ch) {
        SegmentKind::Word
    } else if ch.is_ascii_digit() {
        SegmentKind::Number
    } else if is_punct(ch) {
        SegmentKind::Punct
    } else {
        SegmentKind::Other
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_' || is_latin_letter(ch)
}

fn is_latin_letter(ch: char) -> bool {
    ch.is_alphabetic()
        && matches!(
            ch as u32,
            0x00C0..=0x024F | 0x1E00..=0x1EFF | 0x2C60..=0x2C7F | 0xA720..=0xA7FF
        )
}

fn is_punct(ch: char) -> bool {
    (ch.is_ascii_punctuation() && ch != '_')
        || matches!(ch, '\u{00A1}' | '\u{00BF}' | '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{205E}')
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch,
        '\u{2E80}'..='\u{2EFF}'
            | '\u{2F00}'..='\u{2FDF}'
            | '\u{3000}'..='\u{303F}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{3100}'..='\u{312F}'
            | '\u{31A0}'..='\u{31BF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{1100}'..='\u{11FF}'
            | '\u{3130}'..='\u{318F}'
            | '\u{A960}'..='\u{A97F}'
            | '\u{D7B0}'..='\u{D7FF}'
            | '\u{FF00}'..='\u{FFEF}'
            | '\u{1B000}'..='\u{1B16F}'
            | '\u{20000}'..='\u{2FA1F}'
            | '\u{30000}'..='\u{323AF}'
    )
}

pub(crate) fn is_emoji(ch: char) -> bool {
    matches!(
        ch,
        '\u{1F000}'..='\u{1FAFF}'
            | '\u{2600}'..='\u{27BF}'
            | '\u{2B00}'..='\u{2BFF}'
            | '\u{2190}'..='\u{21FF}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{200D}'
            | '\u{20E3}'
    )
}

pub(crate) fn is_dingbat(ch: char) -> bool {
    matches!(
        ch,
        '\u{2190}'..='\u{21FF}' | '\u{2600}'..='\u{27BF}' | '\u{2B00}'..='\u{2BFF}'
    )
}

pub(crate) fn is_regional(ch: char) -> bool {
    matches!(ch, '\u{1F1E6}'..='\u{1F1FF}')
}

pub(crate) fn is_skin_tone(ch: char) -> bool {
    matches!(ch, '\u{1F3FB}'..='\u{1F3FF}')
}

pub(crate) fn is_cyrillic(ch: char) -> bool {
    matches!(
        ch,
        '\u{0400}'..='\u{052F}' | '\u{2DE0}'..='\u{2DFF}' | '\u{A640}'..='\u{A69F}'
    )
}

pub(crate) fn is_greek(ch: char) -> bool {
    matches!(ch, '\u{0370}'..='\u{03FF}' | '\u{1F00}'..='\u{1FFF}')
}

pub(crate) fn is_arabic_hebrew(ch: char) -> bool {
    matches!(
        ch,
        '\u{0590}'..='\u{05FF}'
            | '\u{0600}'..='\u{06FF}'
            | '\u{0700}'..='\u{074F}'
            | '\u{0750}'..='\u{077F}'
            | '\u{0780}'..='\u{07BF}'
            | '\u{08A0}'..='\u{08FF}'
            | '\u{FB50}'..='\u{FDFF}'
            | '\u{FE70}'..='\u{FEFF}'
    )
}

pub(crate) fn is_armenian_georgian(ch: char) -> bool {
    matches!(
        ch,
        '\u{0530}'..='\u{058F}'
            | '\u{10A0}'..='\u{10FF}'
            | '\u{1C90}'..='\u{1CBF}'
            | '\u{2D00}'..='\u{2D2F}'
    )
}

pub(crate) fn is_indic(ch: char) -> bool {
    matches!(
        ch,
        '\u{0900}'..='\u{097F}'
            | '\u{0980}'..='\u{09FF}'
            | '\u{0A00}'..='\u{0A7F}'
            | '\u{0A80}'..='\u{0AFF}'
            | '\u{0B00}'..='\u{0B7F}'
            | '\u{0B80}'..='\u{0BFF}'
            | '\u{0C00}'..='\u{0C7F}'
            | '\u{0C80}'..='\u{0CFF}'
            | '\u{0D00}'..='\u{0D7F}'
            | '\u{0D80}'..='\u{0DFF}'
    )
}

pub(crate) fn is_southeast_asian(ch: char) -> bool {
    matches!(
        ch,
        '\u{0E00}'..='\u{0E7F}'
            | '\u{0E80}'..='\u{0EFF}'
            | '\u{0F00}'..='\u{0FFF}'
            | '\u{1000}'..='\u{109F}'
            | '\u{1780}'..='\u{17FF}'
    )
}

pub(crate) fn is_ethiopic(ch: char) -> bool {
    matches!(
        ch,
        '\u{1200}'..='\u{139F}' | '\u{2D80}'..='\u{2DDF}' | '\u{AB00}'..='\u{AB2F}'
    )
}
