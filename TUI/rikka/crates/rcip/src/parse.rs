//! 增量解析：助手正文按任意切分喂进来，产出正文段与能力调用
//!
//! 只有 `<｜rcip_start｜>` 与 `<｜rcip_end｜>` 之间的内容是调用。信封里是一串工具块：
//! `<｜工具名_start｜>`、原始调用体、同名的 `<｜工具名_end｜>`，块数不限、body 不限长
//!
//! 标记像 HTML 标签：行内、缩进、紧贴前后文字都算，只要标记自身完整；围栏代码块里的
//! 标记仍是文本，那多半是模型在举例
//!
//! 流式增量会把标记切成两半：解析器压住还可能是标记的尾巴，等后续字符到了再判定。
//! 判定为文本就照常交出，判定为标记就按结构处理。回合结束时最后一段也按完整输入处理：
//! 悬空的信封或工具块按拒绝收掉，body 不漏进正文

use crate::tool::is_tool_name;
use crate::{END, RESERVED, START};

/// 一段正文或一次调用
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    /// 普通正文，原样进 transcript
    Text(String),
    Call(Call),
    /// 不该执行的内容：截断或格式不合约定
    Rejected(RejectReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// 工具开始标记里的名字
    pub tool: String,
    /// 两个标记之间的全部内容：尾部空白已去掉，开标记后紧跟的一个换行也算排版
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    /// 回合结束时信封或工具块还没闭合，多半被输出上限截断
    Unclosed,
    /// 信封里的结构不合约定：缺工具标记、结束标记对不上、夹了普通正文
    Malformed,
}

#[derive(Debug, Clone)]
pub struct Stream {
    /// 还没处理完的尾巴：可能是不完整的标记，也可能是整个未闭合的调用
    buf: String,
    /// `buf` 里已经处理到的位置
    pos: usize,
    /// `pos` 是否落在行首，只用来识别围栏
    at_line_start: bool,
    /// 是否在围栏代码块内
    fence: bool,
    /// 当前行是否已经有过非空白正文，决定信封结束后那一个换行算不算排版
    line_text: bool,
    /// 这封信封是否从行首开始（缩进不算）
    envelope_own_line: bool,
    /// 刚吃完信封结束标记，还在等紧跟的换行到达
    after_end: bool,
    state: State,
}

#[derive(Debug, Clone)]
enum State {
    /// 信封之外
    Outside,
    /// 信封之内、工具块之外：只允许出现空白、工具开始标记或信封结束标记
    Envelope,
    /// 一个工具块之内，`body` 原样累积
    Tool { name: String, body: String },
    /// 结构已坏：吞到信封结束，正文不外泄
    Discard,
}

/// 正文里的一个完整标记
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marker<'a> {
    EnvelopeStart,
    EnvelopeEnd,
    ToolStart(&'a str),
    ToolEnd(&'a str),
    /// 回灌信封的名字，出现在助手正文里是结构错误
    ResultStart,
    ResultEnd,
}

/// 标记前缀的字节上限：名字再长也不该把正文一直压住
const MAX_MARKER: usize = 128;

/// 行首一截的归属，决定压住还是立刻交出
enum Head {
    /// 还可能是围栏，等更多字符
    Undecided,
    /// 已确定是围栏行，要取反 `fence`
    Fence,
    /// 普通正文
    Plain,
}

impl Default for Stream {
    fn default() -> Self {
        Self {
            buf: String::new(),
            pos: 0,
            at_line_start: true,
            fence: false,
            line_text: false,
            envelope_own_line: false,
            after_end: false,
            state: State::Outside,
        }
    }
}

impl Stream {
    /// 喂一段增量。产出的顺序与正文顺序一致
    pub fn push(&mut self, delta: &str, out: &mut Vec<Piece>) {
        if delta.is_empty() {
            return;
        }
        self.buf.push_str(delta);
        self.drain(out, false);
    }

    /// 回合结束：最后一段没有换行也按完整输入处理；未闭合的调用按拒绝处理，
    /// body 不外泄
    pub fn finish(&mut self, out: &mut Vec<Piece>) {
        self.drain(out, true);
        if matches!(&self.state, State::Envelope | State::Tool { .. }) {
            out.push(Piece::Rejected(RejectReason::Unclosed));
        }
        self.state = State::Outside;
        self.fence = false;
        self.at_line_start = true;
        self.line_text = false;
        self.envelope_own_line = false;
        self.after_end = false;
    }

    /// `at_end` 为真表示不会再有输入：此时不再压住疑似标记的尾巴
    fn drain(&mut self, out: &mut Vec<Piece>, at_end: bool) {
        while self.pos < self.buf.len() {
            let keep_going = if matches!(&self.state, State::Outside) {
                self.scan_outside(out, at_end)
            } else if matches!(&self.state, State::Envelope) {
                self.scan_envelope(out, at_end)
            } else if matches!(&self.state, State::Tool { .. }) {
                self.scan_tool(out, at_end)
            } else {
                self.scan_discard(out, at_end)
            };
            if !keep_going {
                break;
            }
        }
        if self.pos > 0 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
    }

    /// 信封之外：围栏行原样交出，其余文本里找信封开始标记
    fn scan_outside(&mut self, out: &mut Vec<Piece>, at_end: bool) -> bool {
        loop {
            if self.pos >= self.buf.len() {
                return true;
            }
            // 信封结束标记后的换行只是那行标记的排版；没跟上来的话在这里补吃
            if self.after_end {
                let rest = &self.buf[self.pos..];
                if rest.starts_with("\r\n") {
                    self.pos += 2;
                    self.at_line_start = true;
                    self.after_end = false;
                    continue;
                }
                if rest.starts_with('\n') {
                    self.pos += 1;
                    self.at_line_start = true;
                    self.after_end = false;
                    continue;
                }
                if rest == "\r" && !at_end {
                    return false;
                }
                self.after_end = false;
            }
            if self.at_line_start {
                match fence_head(&self.buf[self.pos..]) {
                    Head::Undecided if !at_end => return false,
                    Head::Undecided => self.at_line_start = false,
                    Head::Fence => {
                        self.fence = !self.fence;
                        self.at_line_start = false;
                        self.emit_line(out);
                        continue;
                    }
                    Head::Plain => self.at_line_start = false,
                }
                // 行首缩进后直接跟信封开始：缩进是排版，不进正文
                let rest = &self.buf[self.pos..];
                let trimmed = rest.trim_start_matches([' ', '\t']);
                let indent = rest.len() - trimmed.len();
                if trimmed.starts_with(START) {
                    self.pos += indent;
                    self.at_line_start = false;
                    continue;
                }
                if indent > 0 && !at_end && is_start_prefix(trimmed) {
                    return false;
                }
            }
            if self.fence {
                self.emit_line(out);
                continue;
            }
            let rest = &self.buf[self.pos..];
            let mut next = rest.len();
            for (index, ch) in rest.char_indices() {
                if ch == '<' || ch == '\n' {
                    next = index;
                    break;
                }
            }
            if next > 0 {
                let chunk = &rest[..next];
                if chunk.chars().any(|c| !c.is_whitespace()) {
                    self.line_text = true;
                }
                out.push(Piece::Text(chunk.to_owned()));
                self.pos += next;
                self.at_line_start = false;
                continue;
            }
            if rest.starts_with('\n') {
                out.push(Piece::Text("\n".to_owned()));
                self.pos += 1;
                self.at_line_start = true;
                self.line_text = false;
                continue;
            }
            if rest.starts_with(START) {
                self.envelope_own_line = !self.line_text;
                self.pos += START.len();
                self.state = State::Envelope;
                self.at_line_start = false;
                return true;
            }
            if !at_end && is_start_prefix(rest) {
                return false;
            }
            out.push(Piece::Text("<".to_owned()));
            self.pos += 1;
            self.at_line_start = false;
            self.line_text = true;
        }
    }

    /// 信封之内：只认空标记、工具块与信封结束标记，夹带别的内容判结构错误
    fn scan_envelope(&mut self, out: &mut Vec<Piece>, at_end: bool) -> bool {
        loop {
            if self.pos >= self.buf.len() {
                return true;
            }
            let rest = &self.buf[self.pos..];
            let Some(ch) = rest.chars().next() else {
                return true;
            };
            if ch.is_whitespace() {
                self.pos += ch.len_utf8();
                continue;
            }
            if let Some((marker, len)) = marker_at(&self.buf, self.pos) {
                match marker {
                    Marker::EnvelopeEnd => {
                        self.take_end(len);
                        self.state = State::Outside;
                        return true;
                    }
                    Marker::ToolStart(name) => {
                        let name = name.to_owned();
                        self.pos += len;
                        self.state = State::Tool {
                            name,
                            body: String::new(),
                        };
                        return true;
                    }
                    _ => {
                        self.reject(RejectReason::Malformed, out);
                        return true;
                    }
                }
            }
            if !at_end && marker_prefix(rest) {
                return false;
            }
            self.reject(RejectReason::Malformed, out);
            return true;
        }
    }

    /// 工具块之内：同名闭标记才收尾，别的合法工具标记判结构错误
    fn scan_tool(&mut self, out: &mut Vec<Piece>, at_end: bool) -> bool {
        loop {
            if self.pos >= self.buf.len() {
                return true;
            }
            let rest = &self.buf[self.pos..];
            let next = rest.find('<').unwrap_or(rest.len());
            if next > 0 {
                if let State::Tool { body, .. } = &mut self.state {
                    body.push_str(&rest[..next]);
                }
                self.pos += next;
                continue;
            }
            if let Some((marker, len)) = marker_at(&self.buf, self.pos) {
                match marker {
                    Marker::EnvelopeEnd => {
                        self.take_end(len);
                        self.state = State::Outside;
                        out.push(Piece::Rejected(RejectReason::Unclosed));
                        return true;
                    }
                    Marker::ToolEnd(close) => {
                        let close = close.to_owned();
                        let matched =
                            matches!(&self.state, State::Tool { name, .. } if name == &close);
                        if matched {
                            return self.close_tool(len, out);
                        }
                        self.reject(RejectReason::Malformed, out);
                        return true;
                    }
                    Marker::ToolStart(_) => {
                        self.reject(RejectReason::Malformed, out);
                        return true;
                    }
                    // 信封名字出现在调用体里只是原文
                    Marker::EnvelopeStart | Marker::ResultStart | Marker::ResultEnd => {
                        if let State::Tool { body, .. } = &mut self.state {
                            body.push('<');
                        }
                        self.pos += 1;
                        continue;
                    }
                }
            }
            if !at_end && marker_prefix(rest) {
                return false;
            }
            if let State::Tool { body, .. } = &mut self.state {
                body.push('<');
            }
            self.pos += 1;
        }
    }

    /// 已拒绝：吞到信封结束，不再产出第二条提示
    fn scan_discard(&mut self, _out: &mut Vec<Piece>, at_end: bool) -> bool {
        loop {
            if self.pos >= self.buf.len() {
                return true;
            }
            let rest = &self.buf[self.pos..];
            let next = rest.find('<').unwrap_or(rest.len());
            if next > 0 {
                self.pos += next;
                continue;
            }
            if rest.starts_with(END) {
                self.take_end(END.len());
                self.state = State::Outside;
                return true;
            }
            if !at_end && marker_prefix(rest) {
                return false;
            }
            self.pos += 1;
        }
    }

    /// 吃下信封结束标记；独占一行的信封，紧跟的一个换行只是排版，不算正文
    fn take_end(&mut self, len: usize) {
        self.pos += len;
        self.at_line_start = false;
        let own_line = self.envelope_own_line;
        self.envelope_own_line = false;
        if !own_line {
            self.after_end = false;
            return;
        }
        if self.buf[self.pos..].starts_with("\r\n") {
            self.pos += 2;
            self.at_line_start = true;
            self.line_text = false;
        } else if self.buf[self.pos..].starts_with('\n') {
            self.pos += 1;
            self.at_line_start = true;
            self.line_text = false;
        } else {
            self.after_end = true;
        }
    }

    /// 交出一行：到换行为止；没有换行就把缓冲里剩下的全交出去
    fn emit_line(&mut self, out: &mut Vec<Piece>) {
        let rest = &self.buf[self.pos..];
        if let Some(index) = rest.find('\n') {
            out.push(Piece::Text(rest[..=index].to_owned()));
            self.pos += index + 1;
            self.at_line_start = true;
            self.line_text = false;
        } else {
            if rest.chars().any(|c| !c.is_whitespace()) {
                self.line_text = true;
            }
            out.push(Piece::Text(rest.to_owned()));
            self.pos = self.buf.len();
            self.at_line_start = false;
        }
    }

    /// 收下一个工具块：换行排版不算 body，尾部空白也去掉
    fn close_tool(&mut self, len: usize, out: &mut Vec<Piece>) -> bool {
        let State::Tool { name, body } = std::mem::replace(&mut self.state, State::Envelope) else {
            return true;
        };
        self.pos += len;
        let body = trim_leading_newline(&body);
        out.push(Piece::Call(Call {
            tool: name,
            body: body.trim_end().to_owned(),
        }));
        true
    }

    /// 结构坏了：只报一次，后面吞到信封结束
    fn reject(&mut self, reason: RejectReason, out: &mut Vec<Piece>) {
        self.state = State::Discard;
        out.push(Piece::Rejected(reason));
    }
}

/// 判断（已去掉首尾空白的）一行的开头是否构成围栏
fn fence_head(text: &str) -> Head {
    let rest = text.trim_start_matches([' ', '\t']);
    if rest.starts_with("```") || rest.starts_with("~~~") {
        Head::Fence
    } else if rest.len() < 3 && ("```".starts_with(rest) || "~~~".starts_with(rest)) {
        Head::Undecided
    } else {
        Head::Plain
    }
}

/// 这一段是否还可能是信封开始标记的前缀
fn is_start_prefix(text: &str) -> bool {
    !text.is_empty() && text.len() < START.len() && START.starts_with(text)
}

/// 从 `text[at..]` 读一个完整标记；不是标记返回 `None`
fn marker_at(text: &str, at: usize) -> Option<(Marker<'_>, usize)> {
    let rest = text.get(at..)?;
    let inner = rest.strip_prefix("<｜")?;
    let close = inner.find("｜>")?;
    let body = &inner[..close];
    let len = rest.len() - inner.len() + close + "｜>".len();
    let marker = match body {
        "rcip_start" => Marker::EnvelopeStart,
        "rcip_end" => Marker::EnvelopeEnd,
        "rcip_result_start" => Marker::ResultStart,
        "rcip_result_end" => Marker::ResultEnd,
        _ => {
            if let Some(name) = body.strip_suffix("_start") {
                if is_tool_name(name) && !RESERVED.contains(&name) {
                    Marker::ToolStart(name)
                } else {
                    return None;
                }
            } else {
                let name = body.strip_suffix("_end")?;
                if is_tool_name(name) && !RESERVED.contains(&name) {
                    Marker::ToolEnd(name)
                } else {
                    return None;
                }
            }
        }
    };
    Some((marker, len))
}

/// 这一段是否还可能是某个标记的前缀（被流式截断）
fn marker_prefix(text: &str) -> bool {
    if text == "<" {
        return true;
    }
    let Some(inner) = text.strip_prefix("<｜") else {
        return false;
    };
    if inner.len() > MAX_MARKER || inner.contains("｜>") {
        return false;
    }
    // 末尾可能只到了一半的闭标记
    let body = inner.strip_suffix('｜').unwrap_or(inner);
    !body.contains('｜')
        && body
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// 开标记后紧跟的一个换行属于排版，不进 body
fn trim_leading_newline(text: &str) -> &str {
    text.strip_prefix("\r\n")
        .or_else(|| text.strip_prefix('\n'))
        .unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(deltas: &[&str]) -> Vec<Piece> {
        let mut stream = Stream::default();
        let mut out = Vec::new();
        for delta in deltas {
            stream.push(delta, &mut out);
        }
        stream.finish(&mut out);
        out
    }

    fn joined(pieces: &[Piece]) -> String {
        let mut text = String::new();
        for piece in pieces {
            if let Piece::Text(chunk) = piece {
                text.push_str(chunk);
            }
        }
        text
    }

    fn calls(pieces: &[Piece]) -> Vec<(String, String)> {
        pieces
            .iter()
            .filter_map(|piece| match piece {
                Piece::Call(call) => Some((call.tool.clone(), call.body.clone())),
                _ => None,
            })
            .collect()
    }

    fn rejections(pieces: &[Piece]) -> Vec<RejectReason> {
        pieces
            .iter()
            .filter_map(|piece| match piece {
                Piece::Rejected(reason) => Some(*reason),
                _ => None,
            })
            .collect()
    }

    fn call(name: &str, body: &str) -> String {
        format!("<｜rcip_start｜>\n<｜{name}_start｜>\n{body}\n<｜{name}_end｜>\n<｜rcip_end｜>\n")
    }

    #[test]
    fn a_call_sits_between_paragraphs() {
        let pieces = feed(&["前面\n", &call("echo", "hi"), "后面\n"]);
        assert_eq!(joined(&pieces), "前面\n后面\n");
        assert_eq!(calls(&pieces), vec![("echo".into(), "hi".into())]);
        assert!(rejections(&pieces).is_empty());
    }

    #[test]
    fn markers_sit_inline_with_the_text() {
        let pieces = feed(&["前<｜rcip_start｜><｜echo_start｜>hi<｜echo_end｜><｜rcip_end｜>后"]);
        assert_eq!(joined(&pieces), "前后");
        assert_eq!(calls(&pieces), vec![("echo".into(), "hi".into())]);
        assert!(rejections(&pieces).is_empty());
    }

    #[test]
    fn an_inline_envelope_keeps_the_line_break_after_it() {
        let pieces =
            feed(&["前<｜rcip_start｜><｜echo_start｜>hi<｜echo_end｜><｜rcip_end｜>\n后"]);
        assert_eq!(joined(&pieces), "前\n后");
        assert_eq!(calls(&pieces), vec![("echo".into(), "hi".into())]);
    }

    #[test]
    fn an_inline_call_survives_any_split() {
        let source = "前<｜rcip_start｜><｜echo_start｜>hi<｜echo_end｜><｜rcip_end｜>后";
        let whole = feed(&[source]);
        let chars: Vec<String> = source.chars().map(|c| c.to_string()).collect();
        let slices: Vec<&str> = chars.iter().map(String::as_str).collect();
        let split = feed(&slices);
        assert_eq!(joined(&whole), joined(&split));
        assert_eq!(calls(&whole), calls(&split));
        assert_eq!(rejections(&whole), rejections(&split));
    }

    #[test]
    fn splitting_the_deltas_anywhere_gives_the_same_result() {
        let source = format!("前\n{}后", call("echo", "body"));
        let whole = feed(&[&source]);
        let chars: Vec<String> = source.chars().map(|c| c.to_string()).collect();
        let slices: Vec<&str> = chars.iter().map(String::as_str).collect();
        let split = feed(&slices);
        // 分段边界允许不同，正文拼接与调用序列必须一致
        assert_eq!(joined(&whole), joined(&split));
        assert_eq!(calls(&whole), calls(&split));
        assert_eq!(rejections(&whole), rejections(&split));
    }

    #[test]
    fn a_fenced_marker_stays_text() {
        let source = format!("```\n{}```\n", call("echo", "x"));
        let pieces = feed(&[&source]);
        assert!(calls(&pieces).is_empty());
        assert!(joined(&pieces).contains("<｜rcip_start｜>"));
    }

    #[test]
    fn a_marker_in_a_fence_stays_text_even_inline() {
        let pieces = feed(&[
            "```text\n前<｜rcip_start｜><｜echo_start｜>hi<｜echo_end｜><｜rcip_end｜>后\n```\n",
        ]);
        assert!(calls(&pieces).is_empty());
        assert!(joined(&pieces).contains("<｜rcip_start｜>"));
    }

    #[test]
    fn a_fence_split_across_deltas_still_shields_its_markers() {
        // 围栏里的假调用当文本，围栏关闭后的真调用照常执行
        let source = format!("```\n{}```\n{}", call("fake", "1"), call("echo", "hi"));
        let whole = feed(&[&source]);
        let chars: Vec<String> = source.chars().map(|c| c.to_string()).collect();
        let slices: Vec<&str> = chars.iter().map(String::as_str).collect();
        let split = feed(&slices);
        let expected = vec![("echo".into(), "hi".into())];
        assert_eq!(joined(&whole), joined(&split));
        assert_eq!(calls(&whole), expected);
        assert_eq!(calls(&split), expected);
    }

    #[test]
    fn a_single_backtick_line_is_text() {
        let pieces = feed(&["`code` 行内\n"]);
        assert_eq!(joined(&pieces), "`code` 行内\n");
    }

    #[test]
    fn a_call_without_trailing_newlines_still_closes() {
        let source = "<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>";
        let whole = feed(&[source]);
        let chars: Vec<String> = source.chars().map(|c| c.to_string()).collect();
        let slices: Vec<&str> = chars.iter().map(String::as_str).collect();
        let split = feed(&slices);
        let expected = vec![("echo".into(), "hi".into())];
        assert_eq!(calls(&whole), expected);
        assert_eq!(calls(&split), expected);
        assert!(rejections(&whole).is_empty() && rejections(&split).is_empty());
    }

    #[test]
    fn a_dangling_envelope_at_the_end_is_refused() {
        let pieces = feed(&["正文\n<｜rcip_start｜>"]);
        assert_eq!(joined(&pieces), "正文\n");
        assert_eq!(rejections(&pieces), vec![RejectReason::Unclosed]);
    }

    #[test]
    fn an_unclosed_tool_never_leaks_its_body() {
        let pieces = feed(&["正文\n<｜rcip_start｜>\n<｜echo_start｜>\n半截\n"]);
        assert_eq!(joined(&pieces), "正文\n");
        assert_eq!(rejections(&pieces), vec![RejectReason::Unclosed]);
    }

    #[test]
    fn a_tool_closed_by_the_wrong_marker_is_malformed() {
        let pieces =
            feed(&["<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜other_end｜>\n<｜rcip_end｜>\n"]);
        assert!(calls(&pieces).is_empty());
        assert_eq!(rejections(&pieces), vec![RejectReason::Malformed]);
        assert_eq!(joined(&pieces), "");
    }

    #[test]
    fn plain_text_inside_the_envelope_is_malformed() {
        let pieces = feed(&["<｜rcip_start｜>\nhello\n<｜rcip_end｜>\n"]);
        assert!(calls(&pieces).is_empty());
        assert_eq!(rejections(&pieces), vec![RejectReason::Malformed]);
        assert_eq!(joined(&pieces), "");
    }

    #[test]
    fn the_old_tool_header_is_not_accepted() {
        let pieces = feed(&["<｜rcip_start｜>\ntool: echo\nhi\n<｜rcip_end｜>\n"]);
        assert!(calls(&pieces).is_empty());
        assert_eq!(rejections(&pieces), vec![RejectReason::Malformed]);
    }

    #[test]
    fn an_inline_marker_still_starts_a_call() {
        let pieces =
            feed(&["正文<｜rcip_start｜><｜echo_start｜>hi<｜echo_end｜><｜rcip_end｜>后面"]);
        assert_eq!(joined(&pieces), "正文后面");
        assert_eq!(calls(&pieces), vec![("echo".into(), "hi".into())]);
        assert!(rejections(&pieces).is_empty());
    }

    #[test]
    fn an_indented_marker_still_starts_a_call() {
        let pieces = feed(&[
            "  <｜rcip_start｜>\n  <｜echo_start｜>\n  hi\n  <｜echo_end｜>\n  <｜rcip_end｜>\n",
        ]);
        assert_eq!(calls(&pieces), vec![("echo".into(), "  hi".into())]);
    }

    #[test]
    fn one_envelope_holds_as_many_calls_as_the_model_writes() {
        let mut source = String::from("<｜rcip_start｜>\n");
        for index in 0..32 {
            source.push_str(&format!("<｜echo_start｜>\n{index}\n<｜echo_end｜>\n"));
        }
        source.push_str("<｜rcip_end｜>\n");
        let pieces = feed(&[&source]);
        let found = calls(&pieces);
        assert_eq!(found.len(), 32);
        assert_eq!(found[31], ("echo".into(), "31".into()));
        assert!(rejections(&pieces).is_empty());
    }

    #[test]
    fn bodies_are_not_capped() {
        let big = "x".repeat(256 * 1024);
        let pieces = feed(&[&call("echo", &big)]);
        let found = calls(&pieces);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1.len(), big.len());
    }

    #[test]
    fn an_empty_body_is_allowed() {
        let pieces = feed(&[
            "<｜rcip_start｜>\n<｜get_svg_viewer_guide_line_start｜>\n<｜get_svg_viewer_guide_line_end｜>\n<｜rcip_end｜>\n",
        ]);
        assert_eq!(
            calls(&pieces),
            vec![("get_svg_viewer_guide_line".into(), String::new())]
        );
        assert!(rejections(&pieces).is_empty());
    }

    #[test]
    fn a_body_keeps_inner_markers_as_text() {
        let body = "<｜not_a_tool｜>\n第二行";
        let pieces = feed(&[&call("echo", body)]);
        assert_eq!(calls(&pieces), vec![("echo".into(), body.into())]);
    }

    #[test]
    fn a_body_drops_the_line_break_right_after_the_open_marker() {
        let pieces =
            feed(&["<｜rcip_start｜><｜echo_start｜>\n  缩进\n<｜echo_end｜><｜rcip_end｜>"]);
        assert_eq!(calls(&pieces), vec![("echo".into(), "  缩进".into())]);
    }

    #[test]
    fn a_marker_split_inside_the_body_keeps_the_body_whole() {
        let mut stream = Stream::default();
        let mut out = Vec::new();
        stream.push("前<｜rcip_start｜><｜echo_start｜>hi<｜echo_en", &mut out);
        stream.push("d｜><｜rcip_end｜>后", &mut out);
        stream.finish(&mut out);
        assert_eq!(joined(&out), "前后");
        assert_eq!(calls(&out), vec![("echo".into(), "hi".into())]);
        assert!(rejections(&out).is_empty());
    }

    #[test]
    fn an_angle_bracket_that_is_not_a_marker_stays_text() {
        let pieces = feed(&["<b>粗体</b>"]);
        assert_eq!(joined(&pieces), "<b>粗体</b>");
        assert!(calls(&pieces).is_empty());
    }

    #[test]
    fn a_trailing_partial_line_is_flushed_at_the_end() {
        let pieces = feed(&["正文到最后都没有换行"]);
        assert_eq!(joined(&pieces), "正文到最后都没有换行");
    }

    #[test]
    fn a_marker_prefix_is_held_until_it_resolves() {
        let mut stream = Stream::default();
        let mut out = Vec::new();
        stream.push("abc\n<｜rcip_st", &mut out);
        assert_eq!(joined(&out), "abc\n");
        stream.push("art｜>\n", &mut out);
        stream.finish(&mut out);
        assert_eq!(joined(&out), "abc\n");
        assert_eq!(rejections(&out), vec![RejectReason::Unclosed]);
    }

    #[test]
    fn trailing_spaces_still_resolve_into_a_marker() {
        let pieces =
            feed(&["<｜rcip_start｜>  \n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n"]);
        assert_eq!(calls(&pieces), vec![("echo".into(), "hi".into())]);
    }
}
