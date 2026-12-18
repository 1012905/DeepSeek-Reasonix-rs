//! Bracketed-paste ingress. Pasted text is terminal input, not trusted markup:
//! control sequences, record residue and CRLF are normalized before the editor
//! ever sees them.

/// Largest cleaned payload kept; the remainder is dropped and flagged.
pub const PASTE_LIMIT: usize = 8 << 20;

const TAB_WIDTH: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanPaste {
    pub text: String,
    pub lines: usize,
    pub chars: usize,
    pub clipped: bool,
}

pub fn sanitize_paste(raw: &str) -> CleanPaste {
    sanitize_paste_with_limit(raw, PASTE_LIMIT)
}

pub fn sanitize_paste_with_limit(raw: &str, limit: usize) -> CleanPaste {
    let chars: Vec<char> = raw.chars().collect();
    let mut text = String::new();
    let mut clipped = false;
    let mut last_cr = false;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '\u{1b}' {
            // 控制台会把粘贴正文里的换行转成 win32 Enter 记录混在字节流里：
            // 解回换行，不能当控制序列整条丢掉
            if chars.get(index + 1) == Some(&'[')
                && let Some(record) = win32_record(&chars, index + 1)
            {
                if let Some(decoded) = record.text()
                    && !push_char(&mut text, decoded, limit, &mut last_cr)
                {
                    clipped = true;
                    break;
                }
                index = record.end;
                continue;
            }
            index = skip_escape(&chars, index);
            continue;
        }
        if ch == '['
            && let Some(record) = win32_record(&chars, index)
        {
            if let Some(decoded) = record.text()
                && !push_char(&mut text, decoded, limit, &mut last_cr)
            {
                clipped = true;
                break;
            }
            index = record.end;
            continue;
        }
        index += 1;
        if !push_char(&mut text, ch, limit, &mut last_cr) {
            clipped = true;
            break;
        }
    }
    let lines = if text.is_empty() {
        0
    } else {
        text.split('\n').count()
    };
    let chars = text.chars().count();
    CleanPaste {
        text,
        lines,
        chars,
        clipped,
    }
}

fn push_limited(out: &mut String, ch: char, limit: usize) -> bool {
    if out.len().saturating_add(ch.len_utf8()) > limit {
        return false;
    }
    out.push(ch);
    true
}

/// 归一化一个正文字符后放进结果：CR/LF 折叠成一个换行、Tab 展开、控制符丢弃
fn push_char(out: &mut String, ch: char, limit: usize, last_cr: &mut bool) -> bool {
    match ch {
        '\r' => {
            *last_cr = true;
            push_limited(out, '\n', limit)
        }
        '\n' => {
            if std::mem::take(last_cr) {
                return true;
            }
            push_limited(out, '\n', limit)
        }
        '\t' => {
            *last_cr = false;
            (0..TAB_WIDTH).all(|_| push_limited(out, ' ', limit))
        }
        ch if ch.is_control() || ('\u{80}'..='\u{9f}').contains(&ch) => {
            *last_cr = false;
            true
        }
        ch => {
            *last_cr = false;
            push_limited(out, ch, limit)
        }
    }
}

fn skip_escape(chars: &[char], start: usize) -> usize {
    let mut index = start + 1;
    let Some(&kind) = chars.get(index) else {
        return chars.len();
    };
    match kind {
        '[' => {
            index += 1;
            while let Some(&ch) = chars.get(index) {
                index += 1;
                if ('\u{40}'..='\u{7e}').contains(&ch) {
                    break;
                }
            }
            index
        }
        ']' => {
            index += 1;
            while let Some(&ch) = chars.get(index) {
                if ch == '\u{7}' || ch == '\u{9c}' {
                    return index + 1;
                }
                if ch == '\u{1b}' && chars.get(index + 1) == Some(&'\\') {
                    return index + 2;
                }
                index += 1;
            }
            index
        }
        'P' | 'X' | '^' | '_' => {
            index += 1;
            while let Some(&ch) = chars.get(index) {
                if ch == '\u{9c}' {
                    return index + 1;
                }
                if ch == '\u{1b}' && chars.get(index + 1) == Some(&'\\') {
                    return index + 2;
                }
                index += 1;
            }
            index
        }
        _ => index + 1,
    }
}

/// One win32 input record (`[Vk;Sc;Uc;Kd;Cs;Rc_`) found inside a paste body.
///
/// 控制台把粘贴正文里的换行转成 Enter 记录混进字节流；记录可能带 ESC，也可能只剩
/// `[..._` 本身。记录不是垃圾：按下记录要解回字符，抬起记录跳过（否则会重复）
struct Win32Record {
    end: usize,
    vk: u32,
    uc: u32,
    key_down: bool,
}

impl Win32Record {
    /// 记录代表的粘贴正文；CR 保持为 `\r`，好让 CR+LF 记录折叠成一个换行
    fn text(&self) -> Option<char> {
        if !self.key_down {
            return None;
        }
        if self.uc > 0 {
            return match self.uc {
                13 => Some('\r'),
                10 => Some('\n'),
                uc => char::from_u32(uc),
            };
        }
        match self.vk {
            13 => Some('\r'),
            9 => Some('\t'),
            _ => None,
        }
    }
}

/// Parses `[Vk;Sc;Uc;Kd;Cs;Rc_`; `open` must point at the `[`
fn win32_record(chars: &[char], open: usize) -> Option<Win32Record> {
    let mut fields = [0u32; 6];
    let mut separators = 0;
    let mut value = 0u32;
    let mut digits = 0;
    let mut index = open + 1;
    loop {
        let &ch = chars.get(index)?;
        match ch {
            '0'..='9' => {
                value = value
                    .saturating_mul(10)
                    .saturating_add(ch as u32 - '0' as u32);
                digits += 1;
                index += 1;
            }
            ';' if digits > 0 && separators < 5 => {
                fields[separators] = value;
                separators += 1;
                value = 0;
                digits = 0;
                index += 1;
            }
            '_' if digits > 0 && separators == 5 => {
                fields[separators] = value;
                return Some(Win32Record {
                    end: index + 1,
                    vk: fields[0],
                    uc: fields[2],
                    key_down: fields[3] == 1,
                });
            }
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_sequences_are_removed() {
        let clean = sanitize_paste("a\u{1b}[31mb\u{1b}]0;title\u{7}c\tz");
        assert_eq!(clean.text, "abc    z");
        assert_eq!(clean.chars, 8);
    }

    #[test]
    fn crlf_and_lone_cr_become_lf() {
        let clean = sanitize_paste("a\r\nb\rc");
        assert_eq!(clean.text, "a\nb\nc");
        assert_eq!(clean.lines, 3);
    }

    #[test]
    fn c1_string_terminator_ends_osc() {
        let clean = sanitize_paste("\u{1b}]0;title\u{9c}keep");
        assert_eq!(clean.text, "keep");
    }

    #[test]
    fn c1_string_terminator_ends_dcs_and_apc() {
        assert_eq!(sanitize_paste("\u{1b}P1$r\u{9c}keep").text, "keep");
        assert_eq!(sanitize_paste("\u{1b}_apc\u{9c}keep").text, "keep");
        assert_eq!(sanitize_paste("\u{1b}^pm\u{1b}\\keep").text, "keep");
    }

    #[test]
    fn bracketed_markers_are_dropped() {
        let clean = sanitize_paste("a\u{1b}[200~b\u{1b}[201~c");
        assert_eq!(clean.text, "abc");
    }

    #[test]
    fn an_unterminated_sequence_takes_the_rest_with_it() {
        assert_eq!(sanitize_paste("a\u{1b}Pqrsb").text, "a");
        assert_eq!(sanitize_paste("a\u{1b}]0;title").text, "a");
        assert_eq!(sanitize_paste("a\u{1b}").text, "a");
    }

    #[test]
    fn remaining_c0_and_c1_controls_are_dropped() {
        let clean = sanitize_paste("a\u{1}b\u{7f}c\u{85}d");
        assert_eq!(clean.text, "abcd");
    }

    #[test]
    fn win32_records_in_a_paste_body_become_text() {
        // 真实载荷：控制台把换行转成 Enter 按下/抬起记录夹在正文里
        let raw = "a\u{1b}[13;28;13;1;0;1_\u{1b}[13;28;13;0;0;1_b";
        let clean = sanitize_paste(raw);
        assert_eq!(clean.text, "a\nb");
        assert_eq!(clean.lines, 2);

        // 丢了 ESC 的残渣按同样的规则解码
        assert_eq!(sanitize_paste("a[13;28;13;1;0;1_b").text, "a\nb");

        // 抬起记录不重复出字
        assert_eq!(sanitize_paste("a\u{1b}[13;28;13;0;0;1_b").text, "ab");
    }

    #[test]
    fn win32_cr_and_lf_records_fold_into_one_break() {
        // 宿主把粘贴的 CRLF 拼成 CR 记录 + LF 记录，不能变成两个换行
        let raw = "a\u{1b}[13;28;13;1;0;1_\u{1b}[13;28;13;0;0;1_\
                   \u{1b}[10;28;10;1;0;1_\u{1b}[10;28;10;0;0;1_b";
        assert_eq!(sanitize_paste(raw).text, "a\nb");
    }

    #[test]
    fn control_records_are_dropped_like_literal_controls() {
        assert_eq!(sanitize_paste("a\u{1b}[27;1;27;1;0;1_b").text, "ab");
        assert_eq!(sanitize_paste("a\u{1b}[8;14;8;1;0;1_b").text, "ab");
    }

    #[test]
    fn limit_clips_at_a_char_boundary() {
        let clean = sanitize_paste_with_limit("abcdef", 5);
        assert_eq!(clean.text, "abcde");
        assert!(clean.clipped);
        let clean = sanitize_paste_with_limit("你好", 4);
        assert_eq!(clean.text, "你");
        assert!(clean.clipped);
    }
}
