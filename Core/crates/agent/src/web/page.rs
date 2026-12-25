//! The page reducer (Go `builtin/webfetch.go` `htmlToText`/`looksLikeHTML` and
//! `builtin/webimage.go` `pageImages`): a lossy tokenizer→text writer that
//! drops script/style, unescapes entities and inserts block boundaries, plus
//! the candidate harvest `import_web_image` validates membership against.

use serde::Serialize;

/// ≤512 bytes of head scan decide the reducer for misreported content types
/// (Go `looksLikeHTML`).
pub(super) fn looks_like_html(s: &str) -> bool {
    let head = if s.len() > 512 { &s[..512] } else { s };
    let lower = head.to_lowercase();
    lower.contains("<!doctype html") || lower.contains("<html")
}

pub(super) struct ImageCandidate {
    pub url: String,
    pub alt: String,
}

#[derive(Serialize)]
struct WireCandidate {
    url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    alt: String,
}

/// The reducer's text (Go `htmlToText` + `normalizeHTMLText`).
pub(super) fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2 + 16);
    let mut links: Vec<String> = Vec::new();
    let mut skip_depth = 0usize;
    let mut pre_depth = 0usize;
    let mut tokens = TokenStream::new(html);
    while let Some(token) = tokens.next() {
        match token {
            Token::Ignored => {}
            Token::Text(text) => {
                if skip_depth == 0 {
                    write_text(&mut out, &text, pre_depth > 0);
                }
            }
            Token::Start(name, attrs) => {
                let tag = name.to_lowercase();
                if tag == "script" || tag == "style" {
                    skip_depth += 1;
                    continue;
                }
                if skip_depth > 0 {
                    continue;
                }
                if tag == "a" {
                    links.push(attr(&attrs, "href").trim().to_owned());
                    continue;
                }
                start_tag(&mut out, &tag);
                if tag == "pre" {
                    pre_depth += 1;
                }
            }
            Token::SelfClosing(name, _) => {
                let tag = name.to_lowercase();
                if skip_depth == 0 && (is_break_tag(&tag) || is_block_tag(&tag)) {
                    ensure_newline(&mut out);
                }
            }
            Token::End(name) => {
                let tag = name.to_lowercase();
                if skip_depth > 0 {
                    if tag == "script" || tag == "style" {
                        skip_depth -= 1;
                    }
                    continue;
                }
                if tag == "pre" && pre_depth > 0 {
                    pre_depth -= 1;
                }
                end_tag(&mut out, &tag, &mut links);
            }
        }
    }
    normalize_text(&out)
}

fn start_tag(out: &mut String, tag: &str) {
    match tag {
        "title" | "h1" => {
            ensure_blank_line(out);
            out.push_str("# ");
        }
        "h2" => {
            ensure_blank_line(out);
            out.push_str("## ");
        }
        "h3" => {
            ensure_blank_line(out);
            out.push_str("### ");
        }
        "h4" | "h5" | "h6" => {
            ensure_blank_line(out);
            out.push_str("#### ");
        }
        "li" => {
            ensure_newline(out);
            out.push_str("- ");
        }
        "pre" => {
            ensure_blank_line(out);
            out.push_str("```\n");
        }
        "blockquote" => {
            ensure_blank_line(out);
            out.push_str("> ");
        }
        "tr" => ensure_newline(out),
        "td" | "th" => ensure_cell_boundary(out),
        _ => {
            if is_break_tag(tag) || is_block_tag(tag) {
                ensure_newline(out);
            }
        }
    }
}

fn end_tag(out: &mut String, tag: &str, links: &mut Vec<String>) {
    match tag {
        "a" => {
            if let Some(href) = links.pop()
                && !href.is_empty()
            {
                out.push(' ');
                out.push('(');
                out.push_str(&href);
                out.push(')');
            }
        }
        "title" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" => {
            ensure_blank_line(out);
        }
        "pre" => {
            ensure_newline(out);
            out.push_str("```\n");
            ensure_blank_line(out);
        }
        "li" | "p" | "tr" => ensure_newline(out),
        "td" | "th" => {}
        _ => {
            if is_block_tag(tag) {
                ensure_newline(out);
            }
        }
    }
}

fn write_text(out: &mut String, text: &str, pre: bool) {
    let unescaped = unescape_entities(text);
    let normalized = unescaped.replace('\u{a0}', " ");
    let shown = if pre {
        normalized.clone()
    } else {
        collapse_inline(&normalized)
    };
    if shown.trim().is_empty() {
        if !last_is_space(out) {
            out.push(' ');
        }
        return;
    }
    if !pre && !out.is_empty() && !last_is_space(out) && !starts_with_space_or_punct(&shown) {
        out.push(' ');
    }
    out.push_str(&shown);
}

fn collapse_inline(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let leading = s.starts_with(char::is_whitespace);
    let trailing = s.ends_with(char::is_whitespace);
    let fields: Vec<&str> = s.split_whitespace().collect();
    if fields.is_empty() {
        return " ".to_owned();
    }
    let mut out = fields.join(" ");
    if leading {
        out.insert(0, ' ');
    }
    if trailing {
        out.push(' ');
    }
    out
}

fn starts_with_space_or_punct(s: &str) -> bool {
    s.chars()
        .next()
        .is_some_and(|c| c.is_whitespace() || ".,;:!?)]}".contains(c))
}

fn ensure_newline(out: &mut String) {
    if out.is_empty() || out.ends_with('\n') {
        return;
    }
    out.push('\n');
}

fn ensure_blank_line(out: &mut String) {
    if out.is_empty() || out.ends_with("\n\n") {
        return;
    }
    ensure_newline(out);
    out.push('\n');
}

fn ensure_cell_boundary(out: &mut String) {
    if out.is_empty() || out.ends_with('\n') || out.ends_with(" | ") {
        return;
    }
    out.push_str(" | ");
}

fn last_is_space(out: &str) -> bool {
    out.bytes().last().is_some_and(|b| b.is_ascii_whitespace())
}

fn normalize_text(s: &str) -> String {
    let replaced = s.replace("\r\n", "\n");
    let stripped = drop_trailing_spaces(&replaced);
    let collapsed = collapse_blank_runs(&stripped);
    collapsed.trim().to_owned()
}

/// Go `trailingWS`: `[\t ]+\n` → `\n` on every line that ends with one.
fn drop_trailing_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for line in s.split_inclusive('\n') {
        match line.strip_suffix('\n') {
            Some(stem) => {
                out.push_str(stem.trim_end_matches([' ', '\t']));
                out.push('\n');
            }
            None => out.push_str(line),
        }
    }
    out
}

/// Go `multiBlank`: three or more newlines (spaces were stripped above) keep
/// exactly two.
fn collapse_blank_runs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut runs = 0usize;
    for c in s.chars() {
        if c == '\n' {
            runs += 1;
            if runs > 2 {
                continue;
            }
        } else {
            runs = 0;
        }
        out.push(c);
    }
    out
}

fn is_break_tag(tag: &str) -> bool {
    tag == "br" || tag == "hr"
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "body"
            | "caption"
            | "dd"
            | "details"
            | "dialog"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "header"
            | "html"
            | "li"
            | "main"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "table"
            | "tbody"
            | "td"
            | "tfoot"
            | "th"
            | "thead"
            | "tr"
            | "ul"
    )
}

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> &'a str {
    attrs
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
        .unwrap_or_default()
}

/// `html.UnescapeString` for the surface pages actually carry: the common
/// named entities, and numeric decimal/hex references.
fn unescape_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let Some(semi) = tail.find(';') else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        // A real reference is short; a long scan means prose ampersands.
        if semi > 12 || semi == 1 {
            out.push('&');
            rest = &tail[1..];
            continue;
        }
        match decode_entity(&tail[1..semi]) {
            Some(decoded) => {
                out.push_str(&decoded);
                rest = &tail[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn decode_entity(entity: &str) -> Option<String> {
    if let Some(hash) = entity.strip_prefix('#') {
        let code = if let Some(hex) = hash.strip_prefix(['x', 'X']) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            hash.parse::<u32>().ok()?
        };
        return char::from_u32(code).map(|c| c.to_string());
    }
    Some(
        match entity {
            "amp" => "&",
            "lt" => "<",
            "gt" => ">",
            "quot" => "\"",
            "apos" => "'",
            "nbsp" => "\u{a0}",
            "mdash" => "—",
            "ndash" => "–",
            "hellip" => "…",
            "laquo" => "«",
            "raquo" => "»",
            "rsquo" => "\u{2019}",
            "lsquo" => "\u{2018}",
            "rdquo" => "\u{201d}",
            "ldquo" => "\u{201c}",
            "middot" => "·",
            "bull" => "•",
            "trade" => "™",
            "reg" => "®",
            "copy" => "©",
            _ => return None,
        }
        .to_owned(),
    )
}

// --- tokenizer -----------------------------------------------------------------

enum Token {
    /// A comment or doctype: scanned, never written.
    Ignored,
    Text(String),
    Start(String, Vec<(String, String)>),
    SelfClosing(String, Vec<(String, String)>),
    End(String),
}

/// A forgiving tag/text scanner (Go's tolerant net/html tokenizer, reduced to
/// what the writer reads). Names keep their case; readers lowercase.
struct TokenStream<'a> {
    input: &'a [u8],
    at: usize,
}

impl<'a> TokenStream<'a> {
    fn new(input: &'a str) -> Self {
        TokenStream {
            input: input.as_bytes(),
            at: 0,
        }
    }

    fn next(&mut self) -> Option<Token> {
        if self.at >= self.input.len() {
            return None;
        }
        if self.input[self.at] == b'<' {
            return Some(self.tag());
        }
        let start = self.at;
        while self.at < self.input.len() && self.input[self.at] != b'<' {
            self.at += 1;
        }
        Some(Token::Text(
            String::from_utf8_lossy(&self.input[start..self.at]).into_owned(),
        ))
    }

    fn tag(&mut self) -> Token {
        self.at += 1; // '<'
        if self.peek(b'!') {
            self.skip_until(b'>');
            return Token::Ignored;
        }
        let closing = self.peek(b'/');
        if closing {
            self.at += 1;
        }
        let name = self.take_until(&[b'>', b'/', b' ', b'\t', b'\n', b'\r', 0x0c]);
        let mut attrs: Vec<(String, String)> = Vec::new();
        let mut self_closed = false;
        loop {
            self.skip_ws();
            if self.at >= self.input.len() {
                break;
            }
            match self.input[self.at] {
                b'>' => {
                    self.at += 1;
                    break;
                }
                b'/' if self.input.get(self.at + 1).is_some_and(|b| *b == b'>') => {
                    self.at += 2;
                    self_closed = true;
                    break;
                }
                _ => {
                    let key = self.take_until(b"=>/ \t\n\r");
                    if !key.is_empty() {
                        let value = self.read_value();
                        attrs.push((key, value));
                    }
                }
            }
        }
        if closing {
            Token::End(name)
        } else if self_closed || is_void_element(&name) {
            Token::SelfClosing(name, attrs)
        } else {
            Token::Start(name, attrs)
        }
    }

    fn read_value(&mut self) -> String {
        self.skip_ws();
        if !self.peek(b'=') {
            return String::new();
        }
        self.at += 1;
        self.skip_ws();
        let quote = match self.input.get(self.at) {
            Some(b'"') | Some(b'\'') => self.input[self.at],
            _ => 0,
        };
        if quote == 0 {
            let value = self.take_until(b"> \t\n\r");
            return unescape_entities(&value);
        }
        self.at += 1;
        let start = self.at;
        while self.at < self.input.len() && self.input[self.at] != quote {
            self.at += 1;
        }
        let value = String::from_utf8_lossy(&self.input[start..self.at]).into_owned();
        if self.at < self.input.len() {
            self.at += 1;
        }
        unescape_entities(&value)
    }

    fn peek(&self, b: u8) -> bool {
        self.input.get(self.at).is_some_and(|c| *c == b)
    }

    fn skip_ws(&mut self) {
        while self.at < self.input.len() && self.input[self.at].is_ascii_whitespace() {
            self.at += 1;
        }
    }

    fn skip_until(&mut self, stop: u8) {
        while self.at < self.input.len() && self.input[self.at] != stop {
            self.at += 1;
        }
        if self.at < self.input.len() {
            self.at += 1;
        }
    }

    fn take_until(&mut self, stops: &[u8]) -> String {
        let start = self.at;
        while self.at < self.input.len() && !stops.contains(&self.input[self.at]) {
            self.at += 1;
        }
        String::from_utf8_lossy(&self.input[start..self.at]).into_owned()
    }
}

fn is_void_element(name: &str) -> bool {
    matches!(
        name.to_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

// --- image candidates ----------------------------------------------------------

/// The page's image surface, absolutized against the final URL and any
/// `<base href>` (Go `pageImages`): ≤32, deduped, alt dropped past 200 chars,
/// URL past 4096 bytes.
pub(super) fn page_images(html: &str, final_url: &str) -> Vec<ImageCandidate> {
    let base = page_base(html, final_url);
    let mut out: Vec<ImageCandidate> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut tokens = TokenStream::new(html);
    while out.len() < 32 {
        let Some(token) = tokens.next() else { break };
        let (tag, attrs) = match token {
            Token::Start(name, attrs) => (name.to_lowercase(), attrs),
            Token::SelfClosing(name, attrs) => (name.to_lowercase(), attrs),
            _ => continue,
        };
        let alt = attr(&attrs, "alt").to_owned();
        let sources: Vec<&str> = match tag.as_str() {
            "img" => vec![attr(&attrs, "src"), attr(&attrs, "data-src")],
            "meta" => {
                let mut key = attr(&attrs, "property");
                if key.is_empty() {
                    key = attr(&attrs, "name");
                }
                if matches!(key, "og:image" | "og:image:url" | "twitter:image") {
                    vec![attr(&attrs, "content")]
                } else {
                    continue;
                }
            }
            _ => continue,
        };
        for raw in sources {
            if raw.is_empty() {
                continue;
            }
            let Some(abs) = web_image_url(raw, &base) else {
                continue;
            };
            if abs.len() > 4096 || seen.contains(&abs) {
                continue;
            }
            let alt = if alt.chars().count() > 200 {
                String::new()
            } else {
                alt.clone()
            };
            seen.push(abs.clone());
            out.push(ImageCandidate { url: abs, alt });
            if out.len() == 32 {
                return out;
            }
        }
    }
    out
}

/// The first `<base href>` wins when it is usable (Go `pageImageBase`).
fn page_base(html: &str, page: &str) -> String {
    let mut tokens = TokenStream::new(html);
    while let Some(token) = tokens.next() {
        let (name, attrs) = match token {
            Token::Start(name, attrs) => (name, attrs),
            Token::SelfClosing(name, attrs) => (name, attrs),
            _ => continue,
        };
        if !name.eq_ignore_ascii_case("base") {
            continue;
        }
        let href = attr(&attrs, "href");
        if href.is_empty() {
            continue;
        }
        return web_image_url(href, page).unwrap_or_else(|| page.to_owned());
    }
    page.to_owned()
}

/// An absolute HTTP(S) URL without credentials, fragment stripped, relative
/// references resolved against `base` (Go `webImageURL`).
pub(super) fn web_image_url(raw: &str, base: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.starts_with("data:") {
        return None;
    }
    match split_scheme(raw) {
        Some((scheme, rest)) => {
            if scheme != "http" && scheme != "https" {
                return None;
            }
            normalize_url(&scheme, rest)
        }
        None => resolve_relative(base, raw),
    }
}

fn split_scheme(raw: &str) -> Option<(String, &str)> {
    let (scheme, rest) = raw.split_once("://")?;
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    Some((scheme.to_lowercase(), rest))
}

fn normalize_url(scheme: &str, rest: &str) -> Option<String> {
    let without_fragment = rest.split_once('#').map_or(rest, |(head, _)| head);
    let authority_end = without_fragment
        .find(['/', '?'])
        .unwrap_or(without_fragment.len());
    let authority = &without_fragment[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    Some(format!("{scheme}://{without_fragment}"))
}

/// Dot-segment resolution of a relative reference against an absolute base
/// (Go `url.URL.ResolveReference`, enough for page references).
fn resolve_relative(base: &str, reference: &str) -> Option<String> {
    let (scheme, rest) = split_scheme(base)?;
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let base_path = &rest[authority_end..];
    let target = reference
        .split_once('#')
        .map_or(reference, |(path, _)| path);
    let (target_path, target_query) = match target.split_once('?') {
        Some((path, q)) => (path.to_owned(), Some(q.to_owned())),
        None => (target.to_owned(), None),
    };
    let merged = if target_path.starts_with('/') {
        target_path.clone()
    } else {
        let parent = match base_path.rfind('/') {
            Some(at) => &base_path[..at + 1],
            None => "/",
        };
        format!("{parent}{target_path}")
    };
    let leading_slash = merged.starts_with('/');
    let mut segments: Vec<&str> = Vec::new();
    for (at, segment) in merged.split('/').enumerate() {
        match segment {
            "." => continue,
            ".." => {
                segments.pop();
            }
            // The empty head of an absolute path re-joins as one '/'.
            other if !(at == 0 && other.is_empty()) => segments.push(other),
            _ => {}
        }
    }
    let mut path = segments.join("/");
    if leading_slash {
        path.insert(0, '/');
    }
    let query = target_query.map(|q| format!("?{q}")).unwrap_or_default();
    Some(format!("{scheme}://{authority}{path}{query}"))
}

/// The candidate list as the page text carries it (Go `webfetch.fetch`):
/// serialized candidates behind the fixed marker.
pub(super) fn candidates_note(candidates: &[ImageCandidate]) -> String {
    let wire: Vec<WireCandidate> = candidates
        .iter()
        .map(|c| WireCandidate {
            url: c.url.clone(),
            alt: c.alt.clone(),
        })
        .collect();
    let encoded = serde_json::to_string(&wire).unwrap_or_else(|_| "[]".to_owned());
    format!(
        "\n\nImage candidates (untrusted page metadata; import_web_image validates and saves the selected image):\n{encoded}"
    )
}
