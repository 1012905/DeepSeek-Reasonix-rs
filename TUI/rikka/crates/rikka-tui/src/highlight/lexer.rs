//! 行级词法：把一段源码切成覆盖全长的 `TextSpan`
//!
//! 输入先过 `tui_render::sanitize`（tab 展成空格、丢掉回车与控制字符），产出与
//! `TextCache` 的 `row_range` 同一套字节坐标：并排 diff 与任何重排都靠这一点裁 span
//!
//! 扫描按行推进、状态跨行保存：块注释、raw string、三引号与模板串都续到闭合为止，
//! 单行之内不做回溯匹配。预算见 [`MAX_HIGHLIGHT_LINES`] / [`MAX_HIGHLIGHT_BYTES`]，
//! 超出返回 `None` 由调用方回落正文色

use std::ops::Range;

use tui_render::{Style, TextSpan, sanitize};

use crate::theme::Theme;

use super::lang::Language;

/// 超过这个行数不再分词：围栏代码块没有行数上限，流式长块要能兜住
pub const MAX_HIGHLIGHT_LINES: usize = 3_000;
/// 字节上限，理由同上
pub const MAX_HIGHLIGHT_BYTES: usize = 96 * 1024;

/// token 类：词法只认这七类，颜色由主题给
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Plain,
    Keyword,
    String,
    Comment,
    Number,
    Type,
    Function,
}

impl Class {
    fn style(self, theme: &Theme, plain: Style) -> Style {
        match self {
            Self::Plain => plain,
            Self::Keyword => theme.syntax_keyword(),
            Self::String => theme.syntax_string(),
            Self::Comment => theme.syntax_comment(),
            Self::Number => theme.syntax_number(),
            Self::Type => theme.syntax_type(),
            Self::Function => theme.syntax_function(),
        }
    }
}

/// 整段文本 → 覆盖全长的 span；语言认不得或超出预算时返回 `None`
///
/// 返回的 span 首尾相接、总长等于 `sanitize(text)` 的长度，没有归类的段落取正文色
pub fn spans(text: &str, language: Language, theme: &Theme) -> Option<Vec<TextSpan>> {
    spans_with(text, language, theme, theme.body())
}

/// 同 [`spans`]，但没归类的段落改用 `plain`
///
/// diff 靠它把未着色的正文留在增删行色上：上下文行仍是暗色，加行仍是强调色，
/// 只有关键字、字符串这类真 token 换成语法色
pub fn spans_with(
    text: &str,
    language: Language,
    theme: &Theme,
    plain: Style,
) -> Option<Vec<TextSpan>> {
    if text.is_empty() || text.len() > MAX_HIGHLIGHT_BYTES {
        return None;
    }
    if text.lines().take(MAX_HIGHLIGHT_LINES + 1).count() > MAX_HIGHLIGHT_LINES {
        return None;
    }
    let text = sanitize(text);
    if text.is_empty() {
        return None;
    }
    let ranges = match rules(language) {
        Some(rules) => scan_code(&text, language, rules),
        // Markdown 只有标记符号要染色，走单独一趟
        None => scan_markdown(&text),
    };
    Some(
        coalesce(fill(ranges, text.len()))
            .into_iter()
            .map(|(range, class)| TextSpan::new(&text[range], class.style(theme, plain)))
            .collect(),
    )
}

/// 按字节区间裁 span：并排 diff 的物理行、任何重排场景共用
///
/// 行区间一路往后走，游标只前进不回头，单行成本是相交段数而不是全段数；`range`
/// 不得回退到上一次之前（物理行、截断窗口都天然满足）。`spans` 必须是 [`spans`]
/// 的结果（首尾相接），偏移按各段长度累加即得
pub struct SpanCursor<'a> {
    spans: &'a [TextSpan],
    /// 下一段的下标，与 `at` 一起构成游标
    index: usize,
    /// `index` 那一段的起始字节
    at: usize,
}

impl<'a> SpanCursor<'a> {
    pub const fn new(spans: &'a [TextSpan]) -> Self {
        Self {
            spans,
            index: 0,
            at: 0,
        }
    }

    pub fn clip(&mut self, range: Range<usize>) -> Vec<TextSpan> {
        let mut out = Vec::new();
        while let Some(span) = self.spans.get(self.index) {
            let start = self.at;
            if start >= range.end {
                break;
            }
            let end = start + span.text.len();
            if end <= range.start {
                self.index += 1;
                self.at = end;
                continue;
            }
            let from = start.max(range.start);
            let to = end.min(range.end);
            if from < to
                && let Some(text) = span.text.get(from - start..to - start)
            {
                out.push(TextSpan::new(text, span.style));
            }
            // 被行尾截断的段不前进：它跨到下一行，尾巴还要再吃一次
            if end > range.end {
                break;
            }
            self.index += 1;
            self.at = end;
        }
        out
    }
}

/// 分词结果；语言认不得或超预算时整段回落到 `ink`
///
/// 两种情况下 span 都铺满 `sanitize(text)` 全长，调用方可以直接按行裁、按列切。
/// `ink` 同时是没归类段落的颜色：正文用 `theme.body()`，diff 用所在行的行色
pub fn spans_or(
    text: &str,
    language: Option<Language>,
    theme: &Theme,
    ink: Style,
) -> Vec<TextSpan> {
    language
        .and_then(|language| spans_with(text, language, theme, ink))
        .unwrap_or_else(|| vec![TextSpan::new(sanitize(text), ink)])
}

/// 按换行符把一串 span 拆成行：每项对应 `str::lines` 的一行，空行给空项
///
/// 传进来的 span 必须由 [`spans`] 或 [`spans_or`] 产出；跨行状态在那里已经吃完，
/// 这里只做切分，因此整份文件只分词一次
pub fn split_lines(spans: &[TextSpan]) -> Vec<Vec<TextSpan>> {
    let mut out = Vec::new();
    let mut line = Vec::new();
    for span in spans {
        let mut rest = span.text.as_str();
        while let Some(index) = rest.find('\n') {
            let (head, tail) = rest.split_at(index);
            if !head.is_empty() {
                line.push(TextSpan::new(head, span.style));
            }
            out.push(std::mem::take(&mut line));
            rest = &tail[1..];
        }
        if !rest.is_empty() {
            line.push(TextSpan::new(rest, span.style));
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

struct Rules {
    line_comments: &'static [&'static str],
    /// 行注释必须出现在词首：YAML 与 Bash 的 `#` 紧贴前一个词时是普通字符
    comment_at_word: bool,
    block_comment: Option<BlockComment>,
    /// 开符长的排前面，命中第一个即止
    strings: &'static [Quote],
    keywords: &'static [&'static str],
    types: &'static [&'static str],
    /// `$变量` 另算一类（Bash）
    dollar_vars: bool,
}

#[derive(Clone, Copy)]
struct BlockComment {
    open: &'static str,
    close: &'static str,
    /// Rust 的块注释可嵌套；JS、JSONC 不行
    nested: bool,
}

struct Quote {
    open: &'static str,
    close: &'static str,
    escape: bool,
    /// 未闭合时是续到行尾（`false`）还是续到文件尾（`true`）
    multiline: bool,
}

fn rules(language: Language) -> Option<&'static Rules> {
    let rules = match language {
        Language::Rust => &RUST,
        Language::Python => &PYTHON,
        Language::JavaScript | Language::TypeScript => &JAVASCRIPT,
        Language::Json => &JSON,
        Language::Toml => &TOML,
        Language::Yaml => &YAML,
        Language::Bash => &BASH,
        Language::Markdown => return None,
    };
    Some(rules)
}

static RUST: Rules = Rules {
    line_comments: &["//"],
    comment_at_word: false,
    block_comment: Some(BlockComment {
        open: "/*",
        close: "*/",
        nested: true,
    }),
    // 字符字面量与生命周期由 `rust_literal` 单独判，不进这张表
    strings: &[Quote {
        open: "\"",
        close: "\"",
        escape: true,
        multiline: false,
    }],
    keywords: &[
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
        "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move",
        "mut", "pub", "ref", "return", "self", "static", "struct", "super", "trait", "true",
        "type", "union", "unsafe", "use", "where", "while", "yield",
    ],
    types: &[
        "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
        "f32", "f64", "bool", "char", "str", "String", "Self", "Vec", "Option", "Result", "Box",
        "Rc", "Arc", "HashMap", "HashSet", "BTreeMap", "BTreeSet",
    ],
    dollar_vars: false,
};

static PYTHON: Rules = Rules {
    line_comments: &["#"],
    comment_at_word: false,
    block_comment: None,
    strings: &[
        Quote {
            open: "\"\"\"",
            close: "\"\"\"",
            escape: true,
            multiline: true,
        },
        Quote {
            open: "'''",
            close: "'''",
            escape: true,
            multiline: true,
        },
        Quote {
            open: "\"",
            close: "\"",
            escape: true,
            multiline: false,
        },
        Quote {
            open: "'",
            close: "'",
            escape: true,
            multiline: false,
        },
    ],
    keywords: &[
        "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
        "elif", "else", "except", "False", "finally", "for", "from", "global", "if", "import",
        "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return", "True",
        "try", "while", "with", "yield", "match", "case",
    ],
    types: &[
        "int",
        "float",
        "str",
        "bool",
        "bytes",
        "list",
        "dict",
        "set",
        "tuple",
        "object",
        "range",
        "frozenset",
    ],
    dollar_vars: false,
};

static JAVASCRIPT: Rules = Rules {
    line_comments: &["//"],
    comment_at_word: false,
    block_comment: Some(BlockComment {
        open: "/*",
        close: "*/",
        nested: false,
    }),
    strings: &[
        Quote {
            open: "`",
            close: "`",
            escape: true,
            multiline: true,
        },
        Quote {
            open: "\"",
            close: "\"",
            escape: true,
            multiline: false,
        },
        Quote {
            open: "'",
            close: "'",
            escape: true,
            multiline: false,
        },
    ],
    keywords: &[
        "var",
        "let",
        "const",
        "function",
        "return",
        "if",
        "else",
        "for",
        "while",
        "do",
        "switch",
        "case",
        "break",
        "continue",
        "new",
        "delete",
        "typeof",
        "instanceof",
        "in",
        "of",
        "class",
        "extends",
        "super",
        "this",
        "null",
        "undefined",
        "true",
        "false",
        "async",
        "await",
        "yield",
        "import",
        "export",
        "default",
        "from",
        "try",
        "catch",
        "finally",
        "throw",
        "void",
        "static",
        "get",
        "set",
        "interface",
        "type",
        "enum",
        "implements",
        "declare",
        "readonly",
        "public",
        "private",
        "protected",
        "abstract",
        "as",
        "satisfies",
        "namespace",
        "keyof",
        "infer",
        "is",
    ],
    types: &[
        "string", "number", "boolean", "any", "unknown", "never", "object", "symbol", "bigint",
        "Array", "Promise", "Record", "Partial", "Map", "Set", "Date", "RegExp", "Error",
    ],
    dollar_vars: false,
};

static JSON: Rules = Rules {
    // JSONC 允许注释；纯 JSON 里 // 不会出现，认成注释也无害
    line_comments: &["//"],
    comment_at_word: false,
    block_comment: Some(BlockComment {
        open: "/*",
        close: "*/",
        nested: false,
    }),
    strings: &[Quote {
        open: "\"",
        close: "\"",
        escape: true,
        multiline: false,
    }],
    keywords: &["true", "false", "null"],
    types: &[],
    dollar_vars: false,
};

static TOML: Rules = Rules {
    line_comments: &["#"],
    comment_at_word: false,
    block_comment: None,
    strings: &[
        Quote {
            open: "\"\"\"",
            close: "\"\"\"",
            escape: true,
            multiline: true,
        },
        Quote {
            open: "'''",
            close: "'''",
            escape: false,
            multiline: true,
        },
        Quote {
            open: "\"",
            close: "\"",
            escape: true,
            multiline: false,
        },
        Quote {
            open: "'",
            close: "'",
            escape: false,
            multiline: false,
        },
    ],
    keywords: &["true", "false"],
    types: &[],
    dollar_vars: false,
};

static YAML: Rules = Rules {
    line_comments: &["#"],
    comment_at_word: true,
    block_comment: None,
    // YAML 的单双引号可换行，但散文里的撇号更常见：未闭合时停在行尾
    strings: &[
        Quote {
            open: "\"",
            close: "\"",
            escape: true,
            multiline: false,
        },
        Quote {
            open: "'",
            close: "'",
            escape: false,
            multiline: false,
        },
    ],
    keywords: &["true", "false", "null", "yes", "no", "on", "off", "~"],
    types: &[],
    dollar_vars: false,
};

static BASH: Rules = Rules {
    line_comments: &["#"],
    comment_at_word: true,
    block_comment: None,
    strings: &[
        Quote {
            open: "`",
            close: "`",
            escape: true,
            multiline: false,
        },
        Quote {
            open: "\"",
            close: "\"",
            escape: true,
            multiline: false,
        },
        Quote {
            open: "'",
            close: "'",
            escape: false,
            multiline: false,
        },
    ],
    keywords: &[
        "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
        "function", "select", "time", "in", "export", "local", "readonly", "unset", "return",
        "break", "continue", "exit", "shift", "trap", "set", "eval", "exec", "source", "alias",
        "declare", "typeset",
    ],
    types: &[],
    dollar_vars: true,
};

fn scan_code(text: &str, language: Language, rules: &'static Rules) -> Vec<(Range<usize>, Class)> {
    Lexer {
        text,
        bytes: text.as_bytes(),
        language,
        rules,
        spans: Vec::new(),
        pos: 0,
    }
    .run()
}

struct Lexer<'a> {
    text: &'a str,
    bytes: &'a [u8],
    language: Language,
    rules: &'static Rules,
    spans: Vec<(Range<usize>, Class)>,
    pos: usize,
}

impl Lexer<'_> {
    fn run(mut self) -> Vec<(Range<usize>, Class)> {
        while self.pos < self.bytes.len() {
            let start = self.pos;
            let class = self.step();
            if self.pos == start {
                // 防御：任何一步都必须推进，否则整段退化成素色
                self.spans.push((start..self.bytes.len(), Class::Plain));
                break;
            }
            self.spans.push((start..self.pos, class));
        }
        self.spans
    }

    fn step(&mut self) -> Class {
        if let Some(block) = self.rules.block_comment
            && self.at(block.open)
        {
            self.pos = self.block(block);
            return Class::Comment;
        }
        for open in self.rules.line_comments {
            if self.at(open) && (!self.rules.comment_at_word || self.at_word_start()) {
                self.pos = self.line_end(self.pos);
                return Class::Comment;
            }
        }
        if self.language == Language::Rust {
            if let Some(end) = self.rust_literal() {
                self.pos = end;
                return Class::String;
            }
            if self.byte_at(self.pos) == b'\'' {
                // 生命周期：`'a` 没有收尾引号，整段按素色
                self.pos += 1;
                while ident_char(self.byte_at(self.pos)) {
                    self.pos += 1;
                }
                return Class::Plain;
            }
        }
        if let Some(quote) = self.quote_at() {
            return self.string(quote);
        }
        let byte = self.byte_at(self.pos);
        if self.rules.dollar_vars && byte == b'$' {
            self.pos = self.variable();
            return Class::Type;
        }
        if byte == b'['
            && self.language == Language::Toml
            && self.at_line_start()
            && let Some(end) = self.header()
        {
            self.pos = end;
            return Class::Keyword;
        }
        if byte.is_ascii_whitespace() {
            while self.byte_at(self.pos).is_ascii_whitespace() {
                self.pos += 1;
            }
            return Class::Plain;
        }
        if byte.is_ascii_digit() {
            self.pos = self.number();
            return Class::Number;
        }
        if ident_start(byte) {
            return self.identifier();
        }
        self.pos += self.len_at(self.pos);
        Class::Plain
    }

    /// 块注释：可嵌套的语言按层数收口，未闭合续到文件尾
    fn block(&mut self, block: BlockComment) -> usize {
        let mut depth = 1;
        let mut end = self.bytes.len();
        self.pos += block.open.len();
        while self.pos < self.bytes.len() {
            if block.nested && self.at(block.open) {
                depth += 1;
                self.pos += block.open.len();
                continue;
            }
            if self.at(block.close) {
                depth -= 1;
                self.pos += block.close.len();
                if depth == 0 {
                    end = self.pos;
                    break;
                }
                continue;
            }
            self.pos += self.len_at(self.pos);
        }
        end
    }

    /// Rust 的 raw string 与字符字面量；两者都不是就返回 `None` 交给通用路径
    fn rust_literal(&self) -> Option<usize> {
        let byte = self.byte_at(self.pos);
        let raw_prefix = byte == b'r' || (byte == b'b' && self.byte_at(self.pos + 1) == b'r');
        if raw_prefix {
            let mut index = self.pos + if byte == b'r' { 1 } else { 2 };
            let mut hashes = 0;
            while self.byte_at(index) == b'#' {
                hashes += 1;
                index += 1;
            }
            if self.byte_at(index) != b'"' {
                return None;
            }
            index += 1;
            while index < self.bytes.len() {
                if self.byte_at(index) == b'"'
                    && (1..=hashes).all(|offset| self.byte_at(index + offset) == b'#')
                {
                    return Some(index + 1 + hashes);
                }
                index += 1;
            }
            return Some(self.bytes.len());
        }
        if byte != b'\'' {
            return None;
        }
        // 字符字面量：`'x'`、`'\n'`、`'你'`
        let mut index = self.pos + 1;
        if self.byte_at(index) == b'\\' {
            index += 1;
        }
        index += self.len_at(index);
        (self.byte_at(index) == b'\'').then_some(index + 1)
    }

    fn quote_at(&self) -> Option<&'static Quote> {
        self.rules.strings.iter().find(|quote| self.at(quote.open))
    }

    /// 字符串：转义跳过下一个字符；未闭合按 `multiline` 决定停在行尾还是文件尾
    ///
    /// 只有闭合的才标 `String`：单行引号一路走到行尾还没闭合，多半是散文里的撇号
    /// （`name: don't`），染半行串色比不染更刺眼
    fn string(&mut self, quote: &Quote) -> Class {
        let mut index = self.pos + quote.open.len();
        while index < self.bytes.len() {
            let byte = self.byte_at(index);
            if quote.escape && byte == b'\\' {
                index += 1;
                index += self.len_at(index);
                continue;
            }
            if !quote.multiline && byte == b'\n' {
                self.pos = index;
                return Class::Plain;
            }
            if self.text[index..].starts_with(quote.close) {
                self.pos = index + quote.close.len();
                return Class::String;
            }
            index += self.len_at(index);
        }
        self.pos = self.bytes.len();
        if quote.multiline {
            Class::String
        } else {
            Class::Plain
        }
    }

    /// `$NAME` 与 `${NAME}`；`${}` 里不做二次分词，整段算一个变量
    fn variable(&self) -> usize {
        let mut index = self.pos + 1;
        if self.byte_at(index) == b'{' {
            index += 1;
            while index < self.bytes.len() && self.byte_at(index) != b'}' {
                index += 1;
            }
            return (index + 1).min(self.bytes.len());
        }
        while ident_char(self.byte_at(index)) {
            index += 1;
        }
        index.max(self.pos + 1)
    }

    /// TOML 表头：`[table]` 与 `[[array]]`，括号里只放键名，后面至多跟一条注释
    ///
    /// 行首的 `[` 也可能是多行数组里的一条（`deps = [\n    [1, 2],`），按整行判：
    /// 键名认裸键字符，引号里任意字符（`[target.'cfg(unix)'.dependencies]`）
    fn header(&self) -> Option<usize> {
        let rest = &self.text[self.pos..];
        let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
        let doubled = line.starts_with("[[");
        let close = if doubled { "]]" } else { "]" };
        let mut index = close.len();
        let mut quote = None;
        let mut keyed = false;
        while index < line.len() {
            let byte = line.as_bytes()[index];
            if let Some(mark) = quote {
                if byte == mark {
                    quote = None;
                }
            } else if byte == b'\'' || byte == b'"' {
                quote = Some(byte);
                keyed = true;
            } else if line[index..].starts_with(close) {
                break;
            } else if matches!(byte, b'_' | b'-' | b'.' | b' ' | b'\t') {
                keyed |= !byte.is_ascii_whitespace();
            } else if byte.is_ascii_alphanumeric() {
                keyed = true;
            } else {
                return None;
            }
            index += 1;
        }
        let tail = line[index..].strip_prefix(close)?;
        let tail = tail.trim_start();
        if !tail.is_empty() && !tail.starts_with('#') {
            return None;
        }
        keyed.then_some(self.pos + index + close.len())
    }

    fn identifier(&mut self) -> Class {
        let start = self.pos;
        while ident_char(self.byte_at(self.pos)) {
            self.pos += 1;
        }
        let word = &self.text[start..self.pos];
        if self.rules.keywords.contains(&word) {
            return Class::Keyword;
        }
        if self.rules.types.contains(&word) {
            return Class::Type;
        }
        // 函数名：标识符紧跟左括号
        if self.byte_at(self.pos) == b'(' {
            return Class::Function;
        }
        Class::Plain
    }

    fn number(&mut self) -> usize {
        let mut index = self.pos;
        let mut based = false;
        if self.byte_at(index) == b'0' {
            let radix = self.byte_at(index + 1);
            let digits: fn(u8) -> bool = match radix {
                b'x' | b'X' => |byte| byte.is_ascii_hexdigit() || byte == b'_',
                b'b' | b'B' => |byte| matches!(byte, b'0' | b'1' | b'_'),
                b'o' | b'O' => |byte| matches!(byte, b'0'..=b'7' | b'_'),
                _ => |_| false,
            };
            if matches!(radix, b'x' | b'X' | b'b' | b'B' | b'o' | b'O') {
                index += 2;
                while digits(self.byte_at(index)) {
                    index += 1;
                }
                based = true;
            }
        }
        if !based {
            while self.byte_at(index).is_ascii_digit() || self.byte_at(index) == b'_' {
                index += 1;
            }
            if self.byte_at(index) == b'.' && self.byte_at(index + 1).is_ascii_digit() {
                index += 1;
                while self.byte_at(index).is_ascii_digit() || self.byte_at(index) == b'_' {
                    index += 1;
                }
            }
            if matches!(self.byte_at(index), b'e' | b'E') {
                let mut exponent = index + 1;
                if matches!(self.byte_at(exponent), b'+' | b'-') {
                    exponent += 1;
                }
                if self.byte_at(exponent).is_ascii_digit() {
                    index = exponent;
                    while self.byte_at(index).is_ascii_digit() {
                        index += 1;
                    }
                }
            }
        }
        // 后缀：`1u32`、`1.0f64`、`10usize`
        while self.byte_at(index).is_ascii_alphanumeric() {
            index += 1;
        }
        index.max(self.pos + 1)
    }

    fn at(&self, needle: &str) -> bool {
        self.text[self.pos..].starts_with(needle)
    }

    fn byte_at(&self, index: usize) -> u8 {
        self.bytes.get(index).copied().unwrap_or(0)
    }

    fn len_at(&self, index: usize) -> usize {
        self.text
            .get(index..)
            .and_then(|rest| rest.chars().next())
            .map_or(1, char::len_utf8)
    }

    fn line_end(&self, from: usize) -> usize {
        self.text[from..]
            .find('\n')
            .map_or(self.bytes.len(), |offset| from + offset)
    }

    /// 行注释的词首：行首或前一个字符是空白与常见分隔符
    fn at_word_start(&self) -> bool {
        match self
            .pos
            .checked_sub(1)
            .and_then(|index| self.bytes.get(index))
        {
            None => true,
            Some(&byte) => byte.is_ascii_whitespace() || matches!(byte, b';' | b'|' | b'&' | b'('),
        }
    }

    fn at_line_start(&self) -> bool {
        self.text[..self.pos]
            .rsplit('\n')
            .next()
            .is_none_or(|prefix| prefix.chars().all(char::is_whitespace))
    }
}

/// Markdown 只染标记符号：围栏、标题、引用、列表符号、行内代码与链接地址
fn scan_markdown(text: &str) -> Vec<(Range<usize>, Class)> {
    let mut spans = Vec::new();
    let mut offset = 0usize;
    for line in text.split('\n') {
        let end = offset + line.len();
        let start = offset + (line.len() - line.trim_start().len());
        let trimmed = &text[start..end];
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            spans.push((start..end, Class::Keyword));
        } else {
            if let Some(marker) = line_marker(trimmed) {
                spans.push((start..start + marker, Class::Keyword));
                markdown_inline(text, start + marker, end, &mut spans);
            } else {
                markdown_inline(text, start, end, &mut spans);
            }
        }
        offset = end + 1;
    }
    spans
}

/// 行首标记的字节长度：标题的 `#`、引用 `>`、列表符号
fn line_marker(line: &str) -> Option<usize> {
    let hashes = line.bytes().take_while(|byte| *byte == b'#').count();
    if hashes > 0 && hashes <= 6 && line.as_bytes().get(hashes) == Some(&b' ') {
        return Some(hashes);
    }
    if line.starts_with('>') {
        return Some(1);
    }
    for marker in ["- ", "* ", "+ "] {
        if line.starts_with(marker) {
            return Some(1);
        }
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0
        && line.as_bytes().get(digits) == Some(&b'.')
        && line.as_bytes().get(digits + 1) == Some(&b' ')
    {
        return Some(digits + 1);
    }
    None
}

/// 行内代码与链接地址；反引号只认成对的，落单的当普通字符
fn markdown_inline(text: &str, from: usize, end: usize, spans: &mut Vec<(Range<usize>, Class)>) {
    let mut index = from;
    while index < end {
        let byte = text.as_bytes()[index];
        if byte == b'`' {
            let open = index;
            let mut close = index + 1;
            while close < end && text.as_bytes()[close] != b'`' {
                close += 1;
            }
            if close < end {
                spans.push((open..close + 1, Class::String));
                index = close + 1;
                continue;
            }
            break;
        }
        if byte == b']' && text.as_bytes().get(index + 1) == Some(&b'(') {
            let open = index + 2;
            let mut close = open;
            while close < end && text.as_bytes()[close] != b')' {
                close += 1;
            }
            if close < end {
                spans.push((open..close, Class::String));
                index = close + 1;
                continue;
            }
        }
        index += char_len(text, index);
    }
}

fn char_len(text: &str, index: usize) -> usize {
    text.get(index..)
        .and_then(|rest| rest.chars().next())
        .map_or(1, char::len_utf8)
}

fn ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn ident_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// 没被任何 token 覆盖的空隙补正文色：扫描器只管标出有颜色的段
fn fill(ranges: Vec<(Range<usize>, Class)>, len: usize) -> Vec<(Range<usize>, Class)> {
    let mut ranges = ranges;
    ranges.sort_by_key(|(range, _)| range.start);
    let mut out = Vec::with_capacity(ranges.len() * 2 + 1);
    let mut at = 0usize;
    for (range, class) in ranges {
        let start = range.start.min(len);
        let end = range.end.min(len);
        if start > at {
            out.push((at..start, Class::Plain));
        }
        if end > start {
            out.push((start..end, class));
            at = end;
        }
    }
    if at < len {
        out.push((at..len, Class::Plain));
    }
    out
}

/// 相邻同类合成一段：span 数量决定绘制时的循环次数，不能按字符散着给
fn coalesce(ranges: Vec<(Range<usize>, Class)>) -> Vec<(Range<usize>, Class)> {
    let mut out: Vec<(Range<usize>, Class)> = Vec::with_capacity(ranges.len());
    for (range, class) in ranges {
        if let Some((last, last_class)) = out.last_mut()
            && *last_class == class
            && last.end == range.start
        {
            last.end = range.end;
            continue;
        }
        out.push((range, class));
    }
    out
}
