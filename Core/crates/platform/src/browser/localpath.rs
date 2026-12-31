//! The disk reading of a typed address (`localpath.go`): which spellings name a
//! place on this machine, and which name a share on another one. Only a form that
//! cannot be a host claims a local file — a drive letter and a separator, `\\`
//! (also `\\?\` and `\\.\`), one leading slash, or `file:`. A share is answered as
//! a network path so the caller can refuse it without touching the filesystem, and
//! the reading is Windows's wherever the host's path rule says so.

#![forbid(unsafe_code)]

/// What a typed address is when it names a place on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    /// Anything else: a host, a URL, text no path rule claims.
    NotPath,
    /// A file on this machine.
    Local,
    /// A UNC share: a file on another machine.
    Network,
    /// A `file:` address with control characters in it.
    Invalid,
}

/// `LocalPathURL`: raw read as a place on disk, and its `file:` URL. A network or
/// invalid reading answers `""` with the kind that says why.
pub fn local_path_url(raw: &str) -> (String, PathKind) {
    let text = trim_typed_space(raw);
    let flat = strip_line_breaks(text);
    if flat.len() >= 6 && flat.as_bytes()[..6].eq_ignore_ascii_case(b"file:/") {
        return file_form(&flat[5..]);
    }
    if let Some(rest) = text.strip_prefix("\\\\?\\") {
        return device_form(rest);
    }
    if let Some(rest) = text.strip_prefix("\\\\.\\") {
        return device_form(rest);
    }
    if let Some((letter, rest)) = split_drive(text) {
        return (
            format!(
                "file:///{letter}:/{}",
                encode_segments(&rest, is_back_or_slash)
            ),
            PathKind::Local,
        );
    }
    if let Some(rest) = text.strip_prefix("\\\\") {
        return unc_form(rest);
    }
    if text.starts_with('/') && !text.starts_with("//") {
        return (
            format!("file:///{}", encode_segments(&text[1..], is_slash)),
            PathKind::Local,
        );
    }
    (String::new(), PathKind::NotPath)
}

/// The white space of JavaScript's `trim` and of `unicode.IsSpace` together, with
/// the byte order mark: what a typed address is cut of.
const TYPED_SPACE: &str = "\t\n\u{b}\u{c}\r \u{85}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\
    \u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";

fn trim_typed_space(s: &str) -> &str {
    s.trim_matches(|c: char| TYPED_SPACE.contains(c))
}

/// Tab, LF and CR wherever they sit, as a URL parser drops them before it reads.
fn strip_line_breaks(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect()
}

/// `uncForm`: `\\host\share\rest` as a `file://host/share` URL, which is another
/// machine's file. A host of `""` is `\\` alone, which claims no place at all.
fn unc_form(rest: &str) -> (String, PathKind) {
    let (host, share) = match rest.find(['\\', '/']) {
        Some(at) => (&rest[..at], &rest[at + 1..]),
        None => (rest, ""),
    };
    if host.is_empty() {
        return (String::new(), PathKind::NotPath);
    }
    (
        format!(
            "file://{}/{}",
            encode_segment(host),
            encode_segments(share, is_back_or_slash)
        ),
        PathKind::Network,
    )
}

/// What follows `\\?\` or `\\.\`: a `UNC\` prefix names a share, a drive names a
/// local file, and anything else is a device namespace this host cannot open.
fn device_form(rest: &str) -> (String, PathKind) {
    if rest.len() >= 4
        && rest
            .get(..3)
            .is_some_and(|head| head.eq_ignore_ascii_case("UNC"))
        && is_back_or_slash(rest.as_bytes()[3])
    {
        return unc_form(&rest[4..]);
    }
    if let Some((letter, tail)) = split_drive(rest) {
        return (
            format!(
                "file:///{letter}:/{tail}",
                tail = encode_segments(&tail, is_back_or_slash)
            ),
            PathKind::Local,
        );
    }
    (String::new(), PathKind::Network)
}

/// What follows `file:` in a typed URL: separators and a host are read the way
/// Windows reads them, so a path that resolves to `//host/…` is a share.
fn file_form(rest: &str) -> (String, PathKind) {
    if rest.chars().any(|r| (r as u32) < 0x20 || r as u32 == 0x7f) {
        return (String::new(), PathKind::Invalid);
    }
    let mut text = rest.replace('\\', "/");
    let mut host = String::new();
    if text.starts_with("//") {
        match text[2..].find('/') {
            Some(cut) => {
                host = text[2..2 + cut].to_owned();
                text = text[2 + cut..].to_owned();
            }
            None => {
                host = text[2..].to_owned();
                text = "/".to_owned();
            }
        }
    }
    let (mut path, tail) = match text.find(['?', '#']) {
        Some(at) => (text[..at].to_owned(), text[at..].to_owned()),
        None => (text, String::new()),
    };
    let head = host.as_bytes();
    if head.len() == 2 && head[1] == b':' && is_letter(head[0]) {
        path = format!("/{host}{path}");
    } else if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return (String::new(), PathKind::Network);
    }
    if path.is_empty() {
        path = "/".to_owned();
    }
    if opens_share(&path) {
        return (String::new(), PathKind::Network);
    }
    (format!("file://{path}{tail}"), PathKind::Local)
}

/// Whether the path, read as a location, opens on a share: a kept first segment
/// that is empty, with something below it. `%5c` and `%2e` spellings count, because
/// the question is the one Windows asks of the decoded name.
fn opens_share(path: &str) -> bool {
    let probe = share_probe(path);
    let mut kept: Vec<&str> = Vec::new();
    for segment in probe.split('/').skip(1) {
        match segment {
            "." => {}
            ".." => {
                kept.pop();
            }
            other => kept.push(other),
        }
    }
    kept.len() > 1 && kept[0].is_empty()
}

const SHARE_PROBES: [(&str, char); 6] = [
    ("%5c", '/'),
    ("%5C", '/'),
    ("%2f", '/'),
    ("%2F", '/'),
    ("%2e", '.'),
    ("%2E", '.'),
];

fn share_probe(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut rest = path;
    'next: while !rest.is_empty() {
        for (from, to) in SHARE_PROBES {
            if let Some(tail) = rest.strip_prefix(from) {
                out.push(to);
                rest = tail;
                continue 'next;
            }
        }
        let mut chars = rest.chars();
        let c = chars.next().unwrap_or('\0');
        out.push(c);
        rest = chars.as_str();
    }
    out
}

/// `splitDrive`: a leading `X:` or `/X:` followed by a separator, as a letter and
/// the path below it. A bare `C:` or a `D:foo` is drive-relative and claims nothing.
fn split_drive(text: &str) -> Option<(String, String)> {
    let text = text.strip_prefix('/').unwrap_or(text);
    let b = text.as_bytes();
    if b.len() < 3 || b[1] != b':' || !is_back_or_slash(b[2]) || !is_letter(b[0]) {
        return None;
    }
    Some((text[..1].to_owned(), text[3..].to_owned()))
}

fn is_letter(b: u8) -> bool {
    (b | 0x20).is_ascii_lowercase()
}

fn is_back_or_slash(b: u8) -> bool {
    b == b'\\' || b == b'/'
}

fn is_slash(b: u8) -> bool {
    b == b'/'
}

/// The non-empty segments of `s` joined with `/`, keeping one trailing `/` when `s`
/// ended on a separator, so a doubled separator is one.
fn encode_segments<F: Fn(u8) -> bool>(s: &str, is_sep: F) -> String {
    let b = s.as_bytes();
    let mut parts: Vec<String> = Vec::new();
    let mut start = 0usize;
    for i in 0..=b.len() {
        if i < b.len() && !is_sep(b[i]) {
            continue;
        }
        if i > start {
            parts.push(encode_segment(&s[start..i]));
        }
        start = i + 1;
    }
    let mut joined = parts.join("/");
    if !parts.is_empty() && !b.is_empty() && is_sep(b[b.len() - 1]) {
        joined.push('/');
    }
    joined
}

const SEGMENT_KEEP: &[u8] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.!~*'()";

fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        if SEGMENT_KEEP.contains(b) {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
