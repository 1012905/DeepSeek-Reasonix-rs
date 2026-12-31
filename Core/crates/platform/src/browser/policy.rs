//! The navigation bound: which page may be loaded, decided before the engine is
//! asked for anything (`policy.go`; the ordering law is `session.go:254`).
//! [`check_url`] is the entry, [`check_current_url`] the second bound on the page a
//! tab already sits on, [`origin_of`] the site-grant identity, and
//! [`serves_workspace`] the loopback predicate — deliberately not the guard, so
//! nobody later reads one as the other. Go bounds redirects nowhere in this
//! package (no `Fetch.enable`, no `Network.setBlockedURLs`), so the landing read is
//! what catches a chain that starts inside a root.

#![forbid(unsafe_code)]

use std::path::Path;

use super::fail::BrowserError;
use super::localpath::{PathKind, local_path_url};

/// Where a `file:` path landed against the roots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileVerdict {
    /// Inside a root once its links resolved.
    Inside,
    /// Outside every root, or a location no root can reach.
    Outside,
    /// A file on another machine, told apart by its spelling alone.
    Network,
    /// Its links, or a root's, could not be read: the scope is unobserved.
    Unresolved,
}

/// What the guard may learn about the host: whose path rules decide a spelling, and
/// what the filesystem says a path really is. Go holds the same two seams
/// (`windowsPaths`, `resolveLinks`) so one table of readings runs anywhere.
pub trait PathHost {
    /// Whether Windows path rules decide this address.
    fn windows_paths(&self) -> bool;
    /// The path with every link replaced by its target, or `None` when the
    /// observation is incomplete.
    fn resolve_links(&self, path: &str) -> Option<String>;
}

/// The running operating system.
pub struct System;

impl PathHost for System {
    fn windows_paths(&self) -> bool {
        cfg!(windows)
    }

    fn resolve_links(&self, path: &str) -> Option<String> {
        // A failed read is not a location: `None` is what refuses, never the
        // unresolved spelling.
        std::fs::canonicalize(Path::new(path))
            .ok()
            .map(|real| real.to_string_lossy().into_owned())
    }
}

/// `checkURL`: the address a page may be loaded from, normalised, or the typed
/// refusal. `roots` is a parameter because this crate is config-blind: it never
/// learns where the workspace is, only what it was handed.
///
/// http and https go anywhere the network does, `about:blank` is the empty page,
/// and a `file:` must lie inside a root once its symlinks resolve. Every other
/// scheme — the browser's own pages, script and data URLs — is refused.
pub fn check_url(raw: &str, roots: &[String], host: &dyn PathHost) -> Result<String, BrowserError> {
    let (address, kind) = as_address(raw);
    match kind {
        PathKind::Network => return Err(network_refusal(&address)),
        PathKind::Invalid => {
            return Err(url_refused(format!(
                "{address:?} is not a valid file address"
            )));
        }
        _ => {}
    }
    let Some(url) = parse_address(&address) else {
        return not_absolute(&address);
    };
    if url.scheme.is_empty() {
        return not_absolute(&address);
    }
    match url.scheme.as_str() {
        "http" | "https" => {
            if url.host.is_empty() {
                return Err(url_refused(format!("{address:?} names no host")));
            }
            Ok(url.string())
        }
        "about" if url.opaque == "blank" => Ok("about:blank".to_owned()),
        "file" => {
            let Some(path) = local_file_path(&url, host) else {
                return Err(outside(&address));
            };
            match judge_file(&path, roots, host) {
                FileVerdict::Network => Err(network_refusal(&address)),
                FileVerdict::Inside => Ok(url.string()),
                FileVerdict::Outside => Err(outside(&address)),
                FileVerdict::Unresolved => Err(url_refused(format!(
                    "{address:?} could not be resolved against the workspace, so its location is not known"
                ))),
            }
        }
        _ => {
            let scheme = &url.scheme;
            Err(url_refused(format!(
                "the {scheme}: scheme is not a page the agent may open"
            )))
        }
    }
}

fn not_absolute(address: &str) -> Result<String, BrowserError> {
    Err(url_refused(format!(
        "{address:?} is not an absolute URL; include the scheme, e.g. https://"
    )))
}

fn outside(address: &str) -> BrowserError {
    url_refused(format!(
        "{address:?} is outside the workspace; a page may only be a local file inside it"
    ))
}

/// `checkCurrentURL`: the second bound, on the page a tab already sits on, which a
/// link from an allowed local file can still leave. The browser's own error page is
/// what a failed load leaves behind and stays readable.
pub fn check_current_url(
    raw: &str,
    roots: &[String],
    host: &dyn PathHost,
) -> Result<(), BrowserError> {
    if raw.is_empty() || raw.starts_with("about:") || raw.starts_with("chrome-error:") {
        return Ok(());
    }
    check_url(raw, roots, host).map(|_| ())
}

/// `judgeFile`: where `path` lies against `roots`. A network spelling is told apart
/// before any lookup, because resolving a share is itself a connection to the
/// machine that names it; containment needs both sides resolved, and an unobserved
/// side never establishes scope.
pub fn judge_file(path: &str, roots: &[String], host: &dyn PathHost) -> FileVerdict {
    let windows = host.windows_paths();
    if path.is_empty() {
        return FileVerdict::Outside;
    }
    if windows && is_network_path(path) {
        return network_verdict(path, roots);
    }
    let mut path = String::from(path);
    if windows && path.len() >= 3 && path.as_bytes()[0] == b'/' && path.as_bytes()[2] == b':' {
        path.remove(0);
    }
    path = from_slash_on(windows, &path);
    // A bare drive is relative to that drive's working directory, which may lie
    // inside a root while the page the browser opens is the drive root.
    if !is_abs_on(windows, &path) {
        return FileVerdict::Outside;
    }
    if windows && is_network_path(&path) {
        return network_verdict(&path, roots);
    }
    let Some(resolved) = host.resolve_links(&path) else {
        return FileVerdict::Unresolved;
    };
    for root in roots {
        let Some(resolved_root) = host.resolve_links(root) else {
            continue;
        };
        if at_or_under(&resolved, &resolved_root, windows) {
            return FileVerdict::Inside;
        }
    }
    FileVerdict::Outside
}

/// `OriginOf`: what a site grant names for an address, or `""` for the empty page
/// and anything that is not a page an agent may open.
pub fn origin_of(raw: &str) -> String {
    let (address, kind) = as_address(raw);
    if matches!(kind, PathKind::Network | PathKind::Invalid) {
        return String::new();
    }
    let url = match parse_address(&address) {
        Some(url) => url,
        None => return String::new(),
    };
    match url.scheme.as_str() {
        "http" | "https" if !url.host.is_empty() => {
            format!("{}://{}", url.scheme, lower_host(&url.host))
        }
        "file" => "file://".to_owned(),
        _ => String::new(),
    }
}

/// Go's `strings.ToLower` over host bytes: an ASCII fold, with the byte that is not
/// valid UTF-8 becoming the single replacement character it decodes to.
fn lower_host(host: &[u8]) -> String {
    let folded: Vec<u8> = host.iter().map(u8::to_ascii_lowercase).collect();
    String::from_utf8_lossy(&folded).into_owned()
}

/// `ServesWorkspace`: whether a page is this workspace's own — a file inside it, or
/// something this machine serves on loopback, where a dev server for the code being
/// edited runs. A page anywhere else exercises code nobody here wrote.
pub fn serves_workspace(raw: &str, roots: &[String], host: &dyn PathHost) -> bool {
    let (address, kind) = as_address(raw);
    if matches!(kind, PathKind::Network | PathKind::Invalid) {
        return false;
    }
    let Some(url) = parse_address(&address) else {
        return false;
    };
    match url.scheme.as_str() {
        "file" => match local_file_path(&url, host) {
            Some(path) => judge_file(&path, roots, host) == FileVerdict::Inside,
            None => false,
        },
        "http" | "https" => {
            let name = url.hostname();
            name == b"127.0.0.1" || name == b"::1" || name.eq_ignore_ascii_case(b"localhost")
        }
        _ => false,
    }
}

/// `asAddress`: raw as the page it names. A path or `file:` URL on disk becomes its
/// normalised `file:` URL; anything else is only trimmed.
fn as_address(raw: &str) -> (String, PathKind) {
    let (address, kind) = local_path_url(raw);
    if kind == PathKind::Local {
        return (address, kind);
    }
    (raw.trim().to_owned(), kind)
}

/// `localFilePath`: the path a `file:` URL names on this machine. A host other than
/// localhost is another machine — Windows opens `file://host/share` as a UNC path —
/// so it names no local file, and `file://C:/x` is a drive, as browsers read it.
fn local_file_path(url: &NavUrl, host: &dyn PathHost) -> Option<String> {
    let host_name = &url.host;
    let path = if host_name.is_empty() || host_name.eq_ignore_ascii_case(b"localhost") {
        url.path.clone()
    } else if host.windows_paths() && is_drive_letter(host_name) {
        // A drive letter is two ASCII bytes; only its colon-bearing spelling reaches here.
        format!("{}{}", String::from_utf8_lossy(host_name), url.path)
    } else {
        return None;
    };
    unescape(&path)
}

fn is_drive_letter(b: &[u8]) -> bool {
    b.len() == 2 && b[1] == b':' && is_letter(b[0])
}

fn is_letter(b: u8) -> bool {
    (b | 0x20).is_ascii_lowercase()
}

fn url_refused(detail: String) -> BrowserError {
    BrowserError::UrlRefused { detail }
}

/// `networkRefusal`: the code says another machine's file, and the refusal stands
/// whatever the roots are, because the path was never looked up.
fn network_refusal(raw: &str) -> BrowserError {
    BrowserError::NetworkPath {
        detail: format!(
            "{raw:?} is a network path, a file on another machine; a page may only be a local \
             file inside the workspace. It was refused without being looked up"
        ),
    }
}

/// `spelledAsNetwork` and `networkVerdict`: a network path is inside only below a
/// root that is itself a network path, compared by spelling with no lookup.
fn network_verdict(path: &str, roots: &[String]) -> FileVerdict {
    if network_scope_on(path, roots).is_none() {
        FileVerdict::Inside
    } else {
        FileVerdict::Network
    }
}

/// Go `fileutil.IsNetworkPath`: a Windows network or device path by spelling alone.
fn is_network_path(path: &str) -> bool {
    let b = path.as_bytes();
    if b.len() >= 4 && is_sep(b[0]) && b[1] == b'?' && b[2] == b'?' && is_sep(b[3]) {
        return !starts_with_drive(&b[4..]);
    }
    if b.len() < 2 || !is_sep(b[0]) || !is_sep(b[1]) {
        return false;
    }
    let rest = &b[2..];
    if rest.len() >= 2 && (rest[0] == b'?' || rest[0] == b'.') && is_sep(rest[1]) {
        return !starts_with_drive(&rest[2..]);
    }
    true
}

fn starts_with_drive(b: &[u8]) -> bool {
    b.len() >= 2 && b[1] == b':' && is_letter(b[0]) && (b.len() == 2 || is_sep(b[2]))
}

/// Go `fileutil.NetworkScopeOn` on the Windows rule, which is the only caller: a
/// network path passes only below a root that is itself a network path. A spelling
/// that cannot be placed under a share is outside every one of them.
fn network_scope_on(path: &str, roots: &[String]) -> Option<String> {
    if let Some(target) = network_parts(path) {
        for root in roots {
            if !is_network_path(root) {
                continue;
            }
            if let Some(base) = network_parts(root)
                && base.len() <= target.len()
                && target[..base.len()] == base[..]
            {
                return None;
            }
        }
    }
    Some(path.to_owned())
}

/// Go `networkParts`: `\\host\share\rest` into folded components, host first.
/// Windows drops trailing dots and spaces from a component and clamps `..` at the
/// share, so both are applied here.
fn network_parts(path: &str) -> Option<Vec<String>> {
    let p = path.replace('/', "\\");
    let b = p.as_bytes();
    let folded = |prefix: &str| {
        p.get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    };
    let strip = if folded("\\\\?\\UNC\\") || folded("\\\\.\\UNC\\") || folded("\\??\\UNC\\") {
        8
    } else if b.len() >= 3 && is_sep(b[0]) && is_sep(b[1]) && b[2] != b'\\' && !namespace_prefix(&p)
    {
        2
    } else {
        return None;
    };
    let mut parts: Vec<String> = Vec::new();
    for component in p[strip..].split('\\') {
        match component {
            "" | "." => continue,
            ".." => {
                if parts.len() > 2 {
                    parts.pop();
                }
                continue;
            }
            _ => {}
        }
        let component = component.trim_end_matches(['.', ' ']);
        if component.is_empty() {
            return None;
        }
        parts.push(component.to_lowercase());
    }
    (parts.len() >= 2).then_some(parts)
}

fn namespace_prefix(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() >= 4 && (b[2] == b'?' || b[2] == b'.') && b[3] == b'\\'
}

/// `filepath.FromSlash` under the host's rule.
fn from_slash_on(windows: bool, path: &str) -> String {
    if windows {
        path.replace('/', "\\")
    } else {
        path.to_owned()
    }
}

/// `filepath.IsAbs` under the host's rule.
fn is_abs_on(windows: bool, path: &str) -> bool {
    let b = path.as_bytes();
    if !windows {
        return b.first() == Some(&b'/');
    }
    if b.len() >= 2 && is_sep(b[0]) && is_sep(b[1]) {
        return true;
    }
    b.len() >= 3 && is_letter(b[0]) && b[1] == b':' && is_sep(b[2])
}

fn is_sep(b: u8) -> bool {
    b == b'\\' || b == b'/'
}

/// The separators the host's rule reads: a POSIX backslash is a filename, not a
/// boundary, so a root cannot be escaped by one.
fn is_sep_on(windows: bool, b: u8) -> bool {
    b == b'/' || (windows && b == b'\\')
}

/// `fileutil.AtOrUnder`: `path` at or below `root`, at a segment boundary, after
/// both sides are absolute-cleaned. Windows path identity ignores letter case.
fn at_or_under(path: &str, root: &str, windows: bool) -> bool {
    let path = clean_on(path, windows);
    let root = clean_on(root, windows);
    if path.is_empty() || root.is_empty() {
        return false;
    }
    let (pb, rb) = (path.as_bytes(), root.as_bytes());
    if pb.len() < rb.len() || !fold_prefix(&pb[..rb.len()], rb, windows) {
        return false;
    }
    pb.len() == rb.len() || is_sep_on(windows, pb[rb.len()])
}

fn fold_prefix(head: &[u8], root: &[u8], windows: bool) -> bool {
    if windows {
        head.eq_ignore_ascii_case(root)
    } else {
        head == root
    }
}

/// `filepath.Clean` under the host's rule: separators unified, `.` dropped, `..`
/// popping, the root or the drive kept. Only what a containment comparison reads.
fn clean_on(path: &str, windows: bool) -> String {
    let b = path.as_bytes();
    let volume = if windows && b.len() >= 2 && is_letter(b[0]) && b[1] == b':' {
        &path[..2]
    } else {
        ""
    };
    let rest = &path[volume.len()..];
    let rooted = if windows {
        rest.starts_with(['/', '\\'])
    } else {
        rest.starts_with('/')
    };
    // A POSIX backslash is a filename, not a boundary, so it survives the clean.
    let components: Vec<&str> = if windows {
        rest.split(['/', '\\']).collect()
    } else {
        rest.split('/').collect()
    };
    let mut parts: Vec<&str> = Vec::new();
    for component in components {
        match component {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    let sep = if windows { '\\' } else { '/' };
    let body = parts.join(&sep.to_string());
    if rooted {
        format!("{volume}{sep}{body}")
    } else if !volume.is_empty() {
        format!("{volume}{body}")
    } else if body.is_empty() {
        ".".to_owned()
    } else {
        body
    }
}

/// The address as the guard reads it: the parts a decision is taken on, with the path
/// unescaped once as `net/url` does and the host held as the bytes it decodes to.
struct NavUrl {
    scheme: String,
    opaque: String,
    /// The authority's host and port, as `url.Host`: bytes, because a host escape
    /// decodes to a byte that is not a character.
    host: Vec<u8>,
    userinfo: String,
    path: String,
    raw_path: String,
    query: String,
    fragment: String,
}

impl NavUrl {
    /// `url.Hostname`: the host without its port and without an IP literal's
    /// brackets.
    fn hostname(&self) -> &[u8] {
        if let Some(close) = self.host.iter().position(|c| *c == b']') {
            return self.host.get(1..close).unwrap_or(&self.host);
        }
        match self.host.iter().rposition(|c| *c == b':') {
            Some(at) => &self.host[..at],
            None => &self.host,
        }
    }

    /// `url.String`: the admitted address re-joined, with the escaped path kept as
    /// written when that spelling is already minimal.
    fn string(&self) -> String {
        let mut out = format!("{}:", self.scheme);
        if !self.opaque.is_empty() {
            out.push_str(&self.opaque);
        } else {
            if !self.host.is_empty() || !self.userinfo.is_empty() || !self.path.is_empty() {
                out.push_str("//");
                if !self.userinfo.is_empty() {
                    out.push_str(&self.userinfo);
                    out.push('@');
                }
                out.push_str(&escape_host(&self.host));
            }
            let escaped = if self.raw_path != self.path && valid_encoded(&self.raw_path) {
                self.raw_path.clone()
            } else {
                escape_path(&self.path)
            };
            if !escaped.is_empty() && !escaped.starts_with('/') && !self.host.is_empty() {
                out.push('/');
            }
            out.push_str(&escaped);
        }
        if !self.query.is_empty() {
            out.push('?');
            out.push_str(&self.query);
        }
        if !self.fragment.is_empty() {
            out.push('#');
            out.push_str(&escape_fragment(&self.fragment));
        }
        out
    }
}

/// `url.Parse` for the questions the guard asks: an address with a scheme, an
/// authority when it names one, and a path. Anything this cannot place is not a
/// page, which is the same answer Go gives a parse failure.
fn parse_address(raw: &str) -> Option<NavUrl> {
    let (before, fragment) = split_at(raw, '#');
    if before.bytes().any(|c| c < 0x20 || c == 0x7f) {
        return None;
    }
    let (target, query) = split_at(before, '?');
    let (scheme, rest) = split_scheme(target);
    if !scheme.is_empty() && !rest.starts_with('/') {
        return Some(NavUrl {
            scheme,
            opaque: rest.to_owned(),
            host: Vec::new(),
            userinfo: String::new(),
            path: String::new(),
            raw_path: String::new(),
            query: query.to_owned(),
            fragment: fragment.to_owned(),
        });
    }
    let (authority, raw_path) = match rest.strip_prefix("//") {
        Some(tail) => match tail.find('/') {
            Some(at) => (&tail[..at], &tail[at..]),
            None => (tail, ""),
        },
        None => ("", rest),
    };
    let (userinfo, host) = parse_authority(authority)?;
    let path = unescape(raw_path)?;
    Some(NavUrl {
        scheme,
        opaque: String::new(),
        host,
        userinfo,
        path,
        raw_path: raw_path.to_owned(),
        query: query.to_owned(),
        fragment: fragment.to_owned(),
    })
}

fn split_at(s: &str, at: char) -> (&str, &str) {
    match s.find(at) {
        Some(i) => (&s[..i], &s[i + 1..]),
        None => (s, ""),
    }
}

/// `url.getScheme`: a leading letter, then URL-scheme characters up to a colon.
fn split_scheme(s: &str) -> (String, &str) {
    let b = s.as_bytes();
    if b.first().is_none_or(|c| !c.is_ascii_alphabetic()) {
        return (String::new(), s);
    }
    let mut i = 1;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'+' | b'-' | b'.')) {
        i += 1;
    }
    if i < b.len() && b[i] == b':' {
        (s[..i].to_lowercase(), &s[i + 1..])
    } else {
        (String::new(), s)
    }
}

/// `url.parseAuthority`: the userinfo is kept because it is part of the address the
/// guard admits, and an authority this cannot place is no authority at all.
fn parse_authority(authority: &str) -> Option<(String, Vec<u8>)> {
    let (userinfo, host) = match authority.rfind('@') {
        Some(at) => (&authority[..at], &authority[at + 1..]),
        None => ("", authority),
    };
    if !userinfo.is_empty() {
        unescape(userinfo)?;
    }
    Some((userinfo.to_owned(), parse_host(host)?))
}

/// `url.parseHost`: an IP literal keeps its brackets and its port; a regular name is
/// validated byte by byte, with a port that is either absent or all digits, and every
/// escape it carries becomes the byte it names.
fn parse_host(host: &str) -> Option<Vec<u8>> {
    if host.starts_with('[') {
        let close = host.rfind(']')?;
        let port = &host[close + 1..];
        if !optional_port(port) {
            return None;
        }
        let inner = &host[1..close];
        let address = match inner.find('%') {
            Some(at) => {
                let zone = &inner[at + 1..];
                if zone.is_empty() || !unescapes_ok(zone) {
                    return None;
                }
                &inner[..at]
            }
            None => inner,
        };
        if !address.contains(':')
            || !address
                .bytes()
                .all(|c| c.is_ascii_hexdigit() || c == b':' || c == b'.')
        {
            return None;
        }
        return Some(decode_host(&format!("[{inner}]{port}")));
    }
    if host.contains('[') || host.contains(']') {
        return None;
    }
    let colon = host.find(':').unwrap_or(host.len());
    let (name, port) = (&host[..colon], &host[colon..]);
    if !optional_port(port) || !host_characters(name) {
        return None;
    }
    Some(decode_host(&format!("{name}{port}")))
}

/// `url.unescape(s, encodeHost)`: the escapes `host_characters` admits — a percent's
/// own, and one for every other byte — become those bytes. A `%` that opens nothing is
/// not a host byte and never reaches here.
fn decode_host(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(value) = hex2(b, i + 1)
        {
            out.push(value);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn optional_port(port: &str) -> bool {
    port.is_empty() || (port.starts_with(':') && port[1..].bytes().all(|c| c.is_ascii_digit()))
}

/// `url.parseHost`: a host carries only host bytes, and the only escape it carries is
/// the one a percent itself needs. An escape for a separator, a colon, or an
/// ordinary letter is not a host, which is the answer `net/url` gives.
fn host_characters(name: &str) -> bool {
    let b = name.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let Some(value) = hex2(b, i + 1) else {
                return false;
            };
            if value != b'%' && value < 0x80 {
                return false;
            }
            i += 3;
            continue;
        }
        if !host_byte(b[i]) {
            return false;
        }
        i += 1;
    }
    true
}

fn host_byte(c: u8) -> bool {
    c >= 0x80
        || c.is_ascii_alphanumeric()
        || matches!(
            c,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b'-'
                | b'.'
                | b'_'
                | b'~'
                | b'['
                | b']'
        )
}

fn unescapes_ok(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if hex2(b, i + 1).is_none() {
                return false;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    true
}

fn hex2(b: &[u8], at: usize) -> Option<u8> {
    let hi = (b.get(at).copied()? as char).to_digit(16)?;
    let lo = (b.get(at + 1).copied()? as char).to_digit(16)?;
    u8::try_from(hi * 16 + lo).ok()
}

/// `url.PathUnescape`: the written bytes of a path component, decoded. Bytes that do
/// not form text are not a path this host can place, so they are no answer.
fn unescape(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(hex2(b, i + 1)?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `url.validEncoded` for a path: whether the address can be written back as it
/// arrived.
fn valid_encoded(s: &str) -> bool {
    s.bytes().all(|c| {
        c >= 0x80
            || c.is_ascii_alphanumeric()
            || matches!(
                c,
                b'!' | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b'-'
                    | b'.'
                    | b'_'
                    | b'~'
                    | b':'
                    | b'@'
                    | b'/'
                    | b'['
                    | b']'
                    | b'%'
            )
    })
}

/// `url.escape` for a host: everything outside the host character set, and every
/// non-ASCII byte, as `%XX`. A decoded host's percent is a literal one, so it is
/// escaped: the address the guard returns names the host it judged.
fn escape_host(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len());
    for c in b {
        if *c < 0x80 && (host_byte(*c) || matches!(*c, b':' | b'@' | b'/')) {
            out.push(*c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

/// `url.escape` for a fragment: the characters a fragment cannot carry as written.
/// Every control byte is here, so none of them reaches the engine.
fn escape_fragment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.bytes() {
        if c <= 0x20 || c == 0x7f || matches!(c, b'"' | b'<' | b'>' | b'`') || c >= 0x80 {
            out.push_str(&format!("%{c:02X}"));
        } else {
            out.push(c as char);
        }
    }
    out
}

/// `url.escape` for a path: everything outside the unreserved and sub-delimited
/// sets, plus every non-ASCII byte, as `%XX`.
fn escape_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.bytes() {
        if c.is_ascii_alphanumeric()
            || matches!(
                c,
                b'!' | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b'-'
                    | b'.'
                    | b'_'
                    | b'~'
                    | b':'
                    | b'@'
                    | b'/'
            )
        {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}
