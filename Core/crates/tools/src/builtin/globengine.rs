//! Glob matching, two layers. `match_filepath` is the Go stdlib
//! `filepath.Match` (used for the non-`**` fast path and its walk); `match`
//! and `split_pattern` port bmatcuk/doublestar v4's `Match`/`SplitPattern`
//! with the `/` separator, which is what the recursive walk and
//! `MatchSlashGlob` consume. Ported rather than reimplemented so the
//! metacharacter semantics (`**`, `[]`, `{a,b}`, escapes) stay identical to
//! what produced the Go oracle results.

#![forbid(unsafe_code)]

use super::pathgo;

/// A malformed pattern (`filepath.ErrBadPattern` / doublestar's equivalent).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("syntax error in pattern")]
pub struct BadPattern;

/// Go `filepath.Match` with `runtime.GOOS` deciding escaping. `name` and
/// `pattern` use the OS separator.
pub fn match_filepath(pattern: &str, name: &str) -> Result<bool, BadPattern> {
    let sep = pathgo::separator() as u8;
    let windows = cfg!(windows);
    let mut pattern = pattern;
    let mut name = name;
    'pattern: while !pattern.is_empty() {
        let (star, chunk, rest) = scan_chunk(pattern, windows);
        pattern = rest;
        if star && chunk.is_empty() {
            return Ok(!name.bytes().any(|b| b == sep));
        }
        // Go: t, ok, err := matchChunk(chunk, name); a plain failure falls
        // through to the star backtrack, an error aborts.
        match match_chunk(chunk, name, windows) {
            ChunkMatch::Ok(t, _is_last_ok) => {
                // matched && (len(t) == 0 || len(pattern) > 0)
                if t == name.len() || !pattern.is_empty() {
                    name = &name[t..];
                    continue 'pattern;
                }
            }
            ChunkMatch::NoMatch(Some(_)) => return Err(BadPattern),
            ChunkMatch::NoMatch(None) => {}
        }
        if star {
            let b = name.as_bytes();
            let mut i = 0usize;
            while i < b.len() && b[i] != sep {
                match match_chunk(chunk, &name[i + 1..], windows) {
                    ChunkMatch::Ok(t, _ok) => {
                        // t is an offset into the sub-slice; the remainder
                        // Go hands back is name[i+1:][t:].
                        if pattern.is_empty() && (b.len() - i - 1) > t {
                            i += 1;
                            continue;
                        }
                        name = &name[i + 1 + t..];
                        continue 'pattern;
                    }
                    ChunkMatch::NoMatch(Some(_)) => return Err(BadPattern),
                    ChunkMatch::NoMatch(None) => {
                        i += 1;
                    }
                }
            }
        }
        return Ok(false);
    }
    Ok(name.is_empty())
}

enum ChunkMatch {
    /// Matched; carries the byte offset in `name` the chunk consumed up to,
    /// and whether the whole name was consumed by this chunk alone.
    Ok(usize, bool),
    NoMatch(Option<BadPattern>),
}

fn scan_chunk(pattern: &str, windows: bool) -> (bool, &str, &str) {
    let b = pattern.as_bytes();
    let mut star = false;
    let mut i = 0usize;
    while i < b.len() && b[i] == b'*' {
        i += 1;
        star = true;
    }
    let start = i;
    let mut in_range = false;
    while i < b.len() {
        match b[i] {
            b'\\' => {
                if !windows && i + 1 < b.len() {
                    i += 1;
                }
            }
            b'[' => in_range = true,
            b']' => in_range = false,
            b'*' if !in_range => {
                return (star, &pattern[start..i], &pattern[i..]);
            }
            _ => {}
        }
        i += 1;
    }
    (star, &pattern[start..], "")
}

/// The rune a `[...]` class tests and how far it advances: a chunk that already
/// lost consumes nothing, and an undecodable byte still consumes one.
fn class_rune(rest: &str, failed: bool) -> (char, usize) {
    if failed {
        return ('\u{FFFD}', 0);
    }
    match decode_rune(rest) {
        Some((c, n)) => (c, n),
        None => ('\u{FFFD}', 1),
    }
}

/// Past a bracketed class, which starts at its first content byte: the rest of
/// the pattern and whether the class rejects `r`. `None` is a malformed class.
fn scan_bracket_class(mut chunk: &str, r: char, windows: bool) -> Option<(&str, bool)> {
    let mut negated = false;
    if !chunk.is_empty() && chunk.as_bytes()[0] == b'^' {
        negated = true;
        chunk = &chunk[1..];
    }
    let mut matched = false;
    let mut nrange = 0usize;
    loop {
        if !chunk.is_empty() && chunk.as_bytes()[0] == b']' && nrange > 0 {
            return Some((&chunk[1..], matched == negated));
        }
        let (lo, rest) = get_esc(chunk, windows).ok()?;
        chunk = rest;
        let mut hi = lo;
        if !chunk.is_empty() && chunk.as_bytes()[0] == b'-' {
            let (h, rest2) = get_esc(&chunk[1..], windows).ok()?;
            hi = h;
            chunk = rest2;
        }
        matched = matched || (lo <= r && r <= hi);
        nrange += 1;
    }
}

fn match_chunk(chunk: &str, s: &str, windows: bool) -> ChunkMatch {
    let mut chunk = chunk;
    let mut failed = false;
    let b = s.as_bytes();
    let mut s_idx = 0usize;
    while !chunk.is_empty() {
        failed = failed || s_idx >= b.len();
        match chunk.as_bytes()[0] {
            b'[' => {
                let (r, adv) = class_rune(&s[s_idx..], failed);
                s_idx += adv;
                match scan_bracket_class(&chunk[1..], r, windows) {
                    None => return ChunkMatch::NoMatch(Some(BadPattern)),
                    Some((rest, mismatched)) => {
                        chunk = rest;
                        failed = failed || mismatched;
                    }
                }
            }
            b'?' => {
                if !failed {
                    failed = s_idx < b.len() && b[s_idx] == pathgo::separator() as u8;
                    if let Some((_, n)) = decode_rune(&s[s_idx..]) {
                        s_idx += n;
                    } else {
                        s_idx += 1;
                    }
                }
                chunk = &chunk[1..];
            }
            b'\\' if !windows => {
                chunk = &chunk[1..];
                if chunk.is_empty() {
                    return ChunkMatch::NoMatch(Some(BadPattern));
                }
                if !failed {
                    failed = s_idx >= b.len() || chunk.as_bytes()[0] != b[s_idx];
                    s_idx += 1;
                }
                chunk = &chunk[1..];
            }
            c => {
                if !failed {
                    failed = s_idx >= b.len() || c != b[s_idx];
                    s_idx += 1;
                }
                chunk = &chunk[1..];
            }
        }
    }
    if failed {
        return ChunkMatch::NoMatch(None);
    }
    ChunkMatch::Ok(s_idx, s_idx >= b.len())
}

fn get_esc(chunk: &str, windows: bool) -> Result<(char, &str), ()> {
    if chunk.is_empty() || chunk.as_bytes()[0] == b'-' || chunk.as_bytes()[0] == b']' {
        return Err(());
    }
    let mut chunk = chunk;
    if chunk.as_bytes()[0] == b'\\' && !windows {
        chunk = &chunk[1..];
        if chunk.is_empty() {
            return Err(());
        }
    }
    let (r, n) = match decode_rune(chunk) {
        Some(x) => x,
        None => return Err(()),
    };
    let nchunk = &chunk[n..];
    if nchunk.is_empty() {
        return Err(());
    }
    Ok((r, nchunk))
}

fn decode_rune(s: &str) -> Option<(char, usize)> {
    let mut it = s.chars();
    let c = it.next()?;
    Some((c, c.len_utf8()))
}

/// doublestar v4 `Match` with the `/` separator. Both sides are slash paths.
pub fn match_doublestar(pattern: &str, name: &str) -> bool {
    match_doublestar_checked(pattern, name).is_ok_and(|m| m)
}

pub fn match_doublestar_checked(pattern: &str, name: &str) -> Result<bool, BadPattern> {
    do_match(pattern, name, -1isize, -1isize, -1isize, -1isize, 0, 0)
}

/// Cursor state the backtracking matcher threads through one pattern walk.
/// The two backtrack pairs are restart points, not positions reached: a
/// literal mismatch consults them to decide whether the walk has another try.
struct MatchState {
    pat_idx: usize,
    name_idx: usize,
    /// `**/` restart: pattern index and the name index the star began at.
    ds_pat_bt: isize,
    ds_name_bt: isize,
    /// `*` restart: pattern index just past the star, name index at its start.
    star_pat_bt: isize,
    star_name_bt: isize,
    /// True while the cursor sits at a segment's first rune, which is what
    /// distinguishes `**/` from a run of `*`.
    start_of_segment: bool,
}

/// What one pattern token tells the match loop to do next.
enum Step {
    /// Token consumed: keep walking.
    Advance,
    /// Literal mismatch: fall through to the backtrack pairs.
    Mismatch,
    /// Terminal verdict for this walk.
    Verdict(Result<bool, BadPattern>),
}

#[allow(clippy::too_many_arguments)]
fn do_match(
    pattern: &str,
    name: &str,
    ds_pat_bt: isize,
    ds_name_bt: isize,
    star_pat_bt: isize,
    star_name_bt: isize,
    pat_idx: usize,
    name_idx: usize,
) -> Result<bool, BadPattern> {
    let mut st = MatchState {
        pat_idx,
        name_idx,
        ds_pat_bt,
        ds_name_bt,
        star_pat_bt,
        star_name_bt,
        start_of_segment: true,
    };
    let pat = pattern.as_bytes();
    let name_len = name.len();
    while st.name_idx < name_len {
        let step = if st.pat_idx < pat.len() {
            match pat[st.pat_idx] {
                b'*' => star_step(pattern, &mut st),
                b'?' => any_step(name, &mut st),
                b'[' => class_step(pattern, name, &mut st),
                b'{' => return alt_step(pattern, name, &st),
                b'\\' => escaped_step(pattern, name, &mut st),
                _ => literal_step(pattern, name, &mut st),
            }
        } else {
            Step::Mismatch
        };
        match step {
            Step::Advance => continue,
            Step::Verdict(verdict) => return verdict,
            Step::Mismatch => {}
        }
        if !try_backtrack(name, name_len, &mut st) {
            return Ok(false);
        }
    }
    is_zero_length_pattern(&pattern[st.pat_idx..])
}

/// `*`, and `**` when it opens a segment: either records a restart point.
fn star_step(pattern: &str, st: &mut MatchState) -> Step {
    let pat = pattern.as_bytes();
    let mut pi = st.pat_idx + 1;
    if pi < pat.len() && pat[pi] == b'*' {
        pi += 1;
        if st.start_of_segment {
            if pi >= pat.len() {
                return Step::Verdict(Ok(true));
            }
            let (pr, prl) = decode_rune(&pattern[pi..]).unwrap_or(('/', 1));
            if pr == '/' {
                pi += prl;
                st.pat_idx = pi;
                st.ds_pat_bt = pi as isize;
                st.ds_name_bt = st.name_idx as isize;
                st.star_pat_bt = -1;
                st.star_name_bt = -1;
                return Step::Advance;
            }
        }
    }
    st.start_of_segment = false;
    st.pat_idx = pi;
    st.star_pat_bt = pi as isize;
    st.star_name_bt = st.name_idx as isize;
    Step::Advance
}

/// `?` consumes one non-separator rune.
fn any_step(name: &str, st: &mut MatchState) -> Step {
    st.start_of_segment = false;
    let (nr, nrl) = decode_rune(&name[st.name_idx..]).unwrap_or(('\u{FFFD}', 1));
    if nr == '/' {
        return Step::Mismatch;
    }
    st.pat_idx += 1;
    st.name_idx += nrl;
    Step::Advance
}

/// `[...]`: one name rune against the class body, honouring `!`/`^` negation.
fn class_step(pattern: &str, name: &str, st: &mut MatchState) -> Step {
    let pat = pattern.as_bytes();
    let pat_len = pat.len();
    st.start_of_segment = false;
    let mut pi = st.pat_idx + 1;
    if pi >= pat_len {
        return Step::Verdict(Err(BadPattern));
    }
    let (nr, nrl) = decode_rune(&name[st.name_idx..]).unwrap_or(('\u{FFFD}', 1));
    let negate = pat[pi] == b'!' || pat[pi] == b'^';
    if negate {
        pi += 1;
    }
    if pi >= pat_len || pat[pi] == b']' {
        return Step::Verdict(Err(BadPattern));
    }
    let scan = match scan_class(pattern, &mut pi, nr) {
        Ok(scan) => scan,
        Err(bad) => return Step::Verdict(Err(bad)),
    };
    if scan == ClassScan::Restart {
        st.pat_idx = pi;
        return Step::Advance;
    }
    if (scan == ClassScan::Hit) == negate {
        if pi >= pat_len {
            return Step::Verdict(Err(BadPattern));
        }
        st.pat_idx = pi;
        return Step::Mismatch;
    }
    match index_unescaped_byte(&pattern[pi..], b']', true) {
        Some(ci) => st.pat_idx = pi + ci + 1,
        None => return Step::Verdict(Err(BadPattern)),
    }
    st.name_idx += nrl;
    Step::Advance
}

/// How a class body ended against the name rune.
#[derive(PartialEq, Eq)]
enum ClassScan {
    Hit,
    Miss,
    /// Go's `continue` out of the class scan: the range test consumed the
    /// pattern cursor, so the match loop resumes from it.
    Restart,
}

/// Walk the class body's literals and ranges, leaving `pi` past the last
/// consumed byte.
fn scan_class(pattern: &str, pi: &mut usize, nr: char) -> Result<ClassScan, BadPattern> {
    let pat = pattern.as_bytes();
    let pat_len = pat.len();
    let mut last = '\u{10FFFF}';
    while *pi < pat_len && pat[*pi] != b']' {
        let (mut pr, prl) = decode_rune(&pattern[*pi..]).unwrap_or(('\u{FFFD}', 1));
        *pi += prl;
        if last < '\u{10FFFF}' && pr == '-' && *pi < pat_len && pat[*pi] != b']' {
            if pat[*pi] == b'\\' {
                *pi += 1;
            }
            let (hi, hil) = decode_rune(&pattern[*pi..]).unwrap_or(('\u{FFFD}', 1));
            *pi += hil;
            if last <= nr && nr <= hi {
                return Ok(ClassScan::Hit);
            }
            return Ok(ClassScan::Restart);
        }
        if pr == '\\' {
            let (escaped, el) = decode_rune(&pattern[*pi..]).unwrap_or(('\u{FFFD}', 1));
            pr = escaped;
            *pi += el;
        }
        if pr == nr {
            return Ok(ClassScan::Hit);
        }
        last = pr;
    }
    Ok(ClassScan::Miss)
}

/// `{a,b}`: each alternative is spliced into the pattern and the walk restarts
/// before the brace, which is how doublestar avoids alt-matching state.
fn alt_step(pattern: &str, name: &str, st: &MatchState) -> Result<bool, BadPattern> {
    let before_idx = st.pat_idx;
    let body_idx = before_idx + 1;
    let closing =
        index_matched_closing_alt(&pattern[body_idx..], true).ok_or(BadPattern)? + body_idx;
    let mut alt_idx = body_idx;
    while let Some(offset) = index_next_alt(&pattern[alt_idx..closing], true) {
        let comma = alt_idx + offset;
        let rewritten = splice_alt(pattern, before_idx, alt_idx, comma, closing);
        if do_match(
            &rewritten,
            name,
            st.ds_pat_bt,
            st.ds_name_bt,
            st.star_pat_bt,
            st.star_name_bt,
            before_idx,
            st.name_idx,
        )? {
            return Ok(true);
        }
        alt_idx = comma + 1;
    }
    let rewritten = splice_alt(pattern, before_idx, alt_idx, closing, closing);
    do_match(
        &rewritten,
        name,
        st.ds_pat_bt,
        st.ds_name_bt,
        st.star_pat_bt,
        st.star_name_bt,
        before_idx,
        st.name_idx,
    )
}

fn splice_alt(pattern: &str, before_idx: usize, from: usize, to: usize, closing: usize) -> String {
    format!(
        "{}{}{}",
        &pattern[..before_idx],
        &pattern[from..to],
        &pattern[closing + 1..]
    )
}

/// An escaped pattern rune, compared literally against the name rune.
fn escaped_step(pattern: &str, name: &str, st: &mut MatchState) -> Step {
    let pat = pattern.as_bytes();
    let mut pi = st.pat_idx + 1;
    if pi >= pat.len() {
        return Step::Verdict(Err(BadPattern));
    }
    let (pr, prl) = decode_rune(&pattern[pi..]).unwrap_or(('\u{FFFD}', 1));
    let (nr, nrl) = decode_rune(&name[st.name_idx..]).unwrap_or(('\u{FFFD}', 1));
    pi += prl;
    st.pat_idx = pi;
    if pr != nr {
        return Step::Mismatch;
    }
    st.name_idx += nrl;
    st.start_of_segment = pr == '/';
    Step::Advance
}

/// A plain pattern rune, compared literally against the name rune.
fn literal_step(pattern: &str, name: &str, st: &mut MatchState) -> Step {
    let (pr, prl) = decode_rune(&pattern[st.pat_idx..]).unwrap_or(('\u{FFFD}', 1));
    let (nr, nrl) = decode_rune(&name[st.name_idx..]).unwrap_or(('\u{FFFD}', 1));
    if pr != nr {
        return Step::Mismatch;
    }
    st.pat_idx += prl;
    st.name_idx += nrl;
    st.start_of_segment = pr == '/';
    Step::Advance
}

/// Take the nearest live restart point: `*` swallows one more non-separator
/// rune, else `**/` skips to the next separator. False means the walk is done.
fn try_backtrack(name: &str, name_len: usize, st: &mut MatchState) -> bool {
    if st.star_pat_bt >= 0 {
        let (nr, nrl) = decode_rune(&name[st.star_name_bt as usize..]).unwrap_or(('\u{FFFD}', 1));
        if nr != '/' {
            st.star_name_bt += nrl as isize;
            st.pat_idx = st.star_pat_bt as usize;
            st.name_idx = st.star_name_bt as usize;
            st.start_of_segment = false;
            return true;
        }
    }
    if st.ds_pat_bt >= 0 {
        st.name_idx = st.ds_name_bt as usize;
        while st.name_idx < name_len {
            let (nr, nrl) = decode_rune(&name[st.name_idx..]).unwrap_or(('\u{FFFD}', 1));
            st.name_idx += nrl;
            if nr == '/' {
                st.ds_name_bt = st.name_idx as isize;
                st.pat_idx = st.ds_pat_bt as usize;
                st.start_of_segment = true;
                return true;
            }
        }
    }
    false
}

fn is_zero_length_pattern(pattern: &str) -> Result<bool, BadPattern> {
    match pattern.len() {
        0 => return Ok(true),
        1 => {
            if pattern == "*" {
                return Ok(true);
            }
        }
        2 => {
            if pattern == "**" {
                return Ok(true);
            }
        }
        3 => {
            let b = pattern.as_bytes();
            if &b[1..] == b"**" && b[0] == b'/' {
                return Ok(true);
            }
            if &b[..2] == b"**" && b[2] == b'/' {
                return Ok(true);
            }
        }
        4 => {
            let b = pattern.as_bytes();
            if &b[1..3] == b"**" && b[0] == b'/' && b[3] == b'/' {
                return Ok(true);
            }
        }
        _ => {}
    }
    if pattern.as_bytes().first() == Some(&b'{') {
        let closing = index_matched_closing_alt(&pattern[1..], true).ok_or(BadPattern)? + 1;
        let mut alt = 1usize;
        while let Some(cio) = index_next_alt(&pattern[alt..closing], true) {
            let comma = cio + alt;
            let rewritten = format!("{}{}", &pattern[alt..comma], &pattern[closing + 1..]);
            if is_zero_length_pattern(&rewritten)? {
                return Ok(true);
            }
            alt = comma + 1;
        }
        let rewritten = format!("{}{}", &pattern[alt..closing], &pattern[closing + 1..]);
        return is_zero_length_pattern(&rewritten);
    }
    Ok(false)
}

fn index_unescaped_byte(s: &str, c: u8, allow_escaping: bool) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if allow_escaping && b[i] == b'\\' {
            i += 1;
        } else if b[i] == c {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn index_matched_closing_alt(s: &str, allow_escaping: bool) -> Option<usize> {
    let b = s.as_bytes();
    let mut alts = 1isize;
    let mut i = 0usize;
    while i < b.len() {
        if allow_escaping && b[i] == b'\\' {
            i += 1;
        } else if b[i] == b'[' {
            i += 1;
            while i < b.len() {
                if allow_escaping && b[i] == b'\\' {
                    i += 1;
                } else if b[i] == b']' {
                    break;
                }
                i += 1;
            }
        } else if b[i] == b'{' {
            alts += 1;
        } else if b[i] == b'}' {
            alts -= 1;
            if alts == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn index_next_alt(s: &str, allow_escaping: bool) -> Option<usize> {
    let b = s.as_bytes();
    let mut alts = 1isize;
    let mut i = 0usize;
    while i < b.len() {
        if allow_escaping && b[i] == b'\\' {
            i += 1;
        } else if b[i] == b'[' {
            i += 1;
            while i < b.len() {
                if allow_escaping && b[i] == b'\\' {
                    i += 1;
                } else if b[i] == b']' {
                    break;
                }
                i += 1;
            }
        } else if b[i] == b'{' {
            alts += 1;
        } else if b[i] == b'}' {
            alts -= 1;
        } else if b[i] == b',' && alts == 1 {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// doublestar v4 `SplitPattern`: the longest literal prefix before the first
/// metacharacter, cut at the last `/` within it. Returns ("." , pattern)
/// when there is nowhere to split. Mirrors utils.go including the
/// splitIdx==0 "/" root case and meta unescaping of the base.
pub fn split_pattern(p: &str) -> (String, String) {
    let mut base = String::from(".");
    let mut pattern = String::from(p);

    let b = p.as_bytes();
    let mut split_idx: isize = -1;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c == b'\\' {
            i += 1;
        } else if c == b'/' {
            split_idx = i as isize;
        } else if c == b'*' || c == b'?' || c == b'[' || c == b'{' {
            break;
        }
        i += 1;
    }

    if split_idx == 0 {
        base = String::from("/");
        pattern = String::from(&p[1..]);
    } else if split_idx > 0 {
        base = unescape_meta(&p[..split_idx as usize]);
        pattern = String::from(&p[split_idx as usize + 1..]);
    }
    (base, pattern)
}

fn unescape_meta(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            i += 1;
        }
        out.push(b[i] as char);
        i += 1;
    }
    out
}

/// `fileutil.MatchSlashGlob`: slash-normalize both sides, doublestar Match,
/// with a `**/` prefix also matching at the root.
pub fn match_slash_glob(path: &str, pattern: &str) -> bool {
    // NormalizeSlashPath is ToSlash(Clean()): on Windows Clean switches the
    // separator back, so the slash form must be re-imposed after cleaning.
    let path = pathgo::to_slash(&pathgo::clean(&pathgo::to_slash(path)));
    let pattern = pathgo::to_slash(&pathgo::clean(&pathgo::to_slash(pattern)));
    if match_doublestar(&pattern, &path) {
        return true;
    }
    if let Some(after) = pattern.strip_prefix("**/") {
        return match_doublestar(after, &path);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filepath_match_matches_go() {
        assert!(match_filepath("*.go", "main.go").unwrap());
        // On Windows the separator is backslash, so '*' matches through
        // '/' and this returns true (Go filepath.Match behavior).
        let want = cfg!(windows);
        assert_eq!(match_filepath("*.go", "src/main.go").unwrap(), want);
        assert!(match_filepath("a?c", "abc").unwrap());
        assert!(match_filepath("[a-c]x", "bx").unwrap());
        assert!(match_filepath("[^a]x", "bx").unwrap());
        assert!(!match_filepath("[^a]x", "ax").unwrap());
        assert!(match_filepath("*", "anything").unwrap());
        assert!(match_filepath("a/*", "a/b").unwrap());
        // On Windows the separator is backslash, so '*' crosses '/'.
        let want = cfg!(windows);
        assert_eq!(match_filepath("a/*", "a/b/c").unwrap(), want);
        assert!(match_filepath("x[y", "x[y").is_err());
    }

    #[test]
    fn doublestar_matches_recursive() {
        // v4's **/ matches zero directories, so a root-level file matches
        // directly; MatchSlashGlob's prefix rule is the wrapper-level
        // guarantee over Clean()ed inputs.
        assert!(match_doublestar("**/*.go", "main.go"));
        assert!(match_doublestar("**/*.go", "src/deep/main.go"));
        assert!(match_doublestar("src/**/*.ts", "src/a/b/c.ts"));
        assert!(match_doublestar("a/**/b", "a/b"));
        assert!(match_doublestar("a/**/b", "a/x/y/b"));
        assert!(!match_doublestar("a/**/b", "a/b/c"));
        assert!(match_doublestar("*.{go,ts}", "main.ts"));
        assert!(!match_doublestar("*.{go,ts}", "main.rs"));
        assert!(match_doublestar("src/*", "src/a"));
        assert!(!match_doublestar("src/*", "src/a/b"));
    }

    #[test]
    fn slash_glob_root_prefix_matches_root() {
        assert!(match_slash_glob("main.go", "**/*.go"));
        assert!(match_slash_glob("src/app.ts", "**/*.{go,ts}"));
        assert!(!match_slash_glob("README.md", "**/*.{go,ts}"));
    }

    #[test]
    fn split_pattern_finds_literal_base() {
        assert_eq!(
            split_pattern("src/**/*_test.go"),
            ("src".into(), "**/*_test.go".into())
        );
        assert_eq!(
            split_pattern("*.go"),
            (String::from("."), String::from("*.go"))
        );
        assert_eq!(
            split_pattern("/abs/**/*.go"),
            ("/abs".into(), "**/*.go".into())
        );
        assert_eq!(split_pattern("meta*/**"), (".".into(), "meta*/**".into()));
    }

    /// Verdicts captured from the pre-split matcher over a pattern x name matrix;
    /// the golden for `do_match`'s step extraction. E = BadPattern.
    const GOLDEN_MATRIX: &[(&str, &str, char)] = &[
        ("a/b", "", '0'),
        ("a/b", "a", '0'),
        ("a/b", "ab", '0'),
        ("a/b", "a/b", '1'),
        ("a/b", "a/b/c", '0'),
        ("a/b", "b", '0'),
        ("a/b", "abc/def", '0'),
        ("a/b", "é", '0'),
        ("a/b", "a/é", '0'),
        ("a/b", "é/a", '0'),
        ("a/b", "a-b", '0'),
        ("a/b", "ac", '0'),
        ("a/b", "{a,b}", '0'),
        ("a/b", "[a]", '0'),
        ("a/b", "a\\b", '0'),
        ("a/b", "a/", '0'),
        ("a/b", "/a", '0'),
        ("a/b", "a//b", '0'),
        ("a/b", "aa/bb", '0'),
        ("a*", "", '0'),
        ("a*", "a", '1'),
        ("a*", "ab", '1'),
        ("a*", "a/b", '0'),
        ("a*", "a/b/c", '0'),
        ("a*", "b", '0'),
        ("a*", "abc/def", '0'),
        ("a*", "é", '0'),
        ("a*", "a/é", '0'),
        ("a*", "é/a", '0'),
        ("a*", "a-b", '1'),
        ("a*", "ac", '1'),
        ("a*", "{a,b}", '0'),
        ("a*", "[a]", '0'),
        ("a*", "a\\b", '1'),
        ("a*", "a/", '0'),
        ("a*", "/a", '0'),
        ("a*", "a//b", '0'),
        ("a*", "aa/bb", '0'),
        ("a/*", "", '0'),
        ("a/*", "a", '0'),
        ("a/*", "ab", '0'),
        ("a/*", "a/b", '1'),
        ("a/*", "a/b/c", '0'),
        ("a/*", "b", '0'),
        ("a/*", "abc/def", '0'),
        ("a/*", "é", '0'),
        ("a/*", "a/é", '1'),
        ("a/*", "é/a", '0'),
        ("a/*", "a-b", '0'),
        ("a/*", "ac", '0'),
        ("a/*", "{a,b}", '0'),
        ("a/*", "[a]", '0'),
        ("a/*", "a\\b", '0'),
        ("a/*", "a/", '1'),
        ("a/*", "/a", '0'),
        ("a/*", "a//b", '0'),
        ("a/*", "aa/bb", '0'),
        ("*/b", "", '0'),
        ("*/b", "a", '0'),
        ("*/b", "ab", '0'),
        ("*/b", "a/b", '1'),
        ("*/b", "a/b/c", '0'),
        ("*/b", "b", '0'),
        ("*/b", "abc/def", '0'),
        ("*/b", "é", '0'),
        ("*/b", "a/é", '0'),
        ("*/b", "é/a", '0'),
        ("*/b", "a-b", '0'),
        ("*/b", "ac", '0'),
        ("*/b", "{a,b}", '0'),
        ("*/b", "[a]", '0'),
        ("*/b", "a\\b", '0'),
        ("*/b", "a/", '0'),
        ("*/b", "/a", '0'),
        ("*/b", "a//b", '0'),
        ("*/b", "aa/bb", '0'),
        ("**", "", '1'),
        ("**", "a", '1'),
        ("**", "ab", '1'),
        ("**", "a/b", '1'),
        ("**", "a/b/c", '1'),
        ("**", "b", '1'),
        ("**", "abc/def", '1'),
        ("**", "é", '1'),
        ("**", "a/é", '1'),
        ("**", "é/a", '1'),
        ("**", "a-b", '1'),
        ("**", "ac", '1'),
        ("**", "{a,b}", '1'),
        ("**", "[a]", '1'),
        ("**", "a\\b", '1'),
        ("**", "a/", '1'),
        ("**", "/a", '1'),
        ("**", "a//b", '1'),
        ("**", "aa/bb", '1'),
        ("**/b", "", '0'),
        ("**/b", "a", '0'),
        ("**/b", "ab", '0'),
        ("**/b", "a/b", '1'),
        ("**/b", "a/b/c", '0'),
        ("**/b", "b", '1'),
        ("**/b", "abc/def", '0'),
        ("**/b", "é", '0'),
        ("**/b", "a/é", '0'),
        ("**/b", "é/a", '0'),
        ("**/b", "a-b", '0'),
        ("**/b", "ac", '0'),
        ("**/b", "{a,b}", '0'),
        ("**/b", "[a]", '0'),
        ("**/b", "a\\b", '0'),
        ("**/b", "a/", '0'),
        ("**/b", "/a", '0'),
        ("**/b", "a//b", '1'),
        ("**/b", "aa/bb", '0'),
        ("a/**", "", '0'),
        ("a/**", "a", '1'),
        ("a/**", "ab", '0'),
        ("a/**", "a/b", '1'),
        ("a/**", "a/b/c", '1'),
        ("a/**", "b", '0'),
        ("a/**", "abc/def", '0'),
        ("a/**", "é", '0'),
        ("a/**", "a/é", '1'),
        ("a/**", "é/a", '0'),
        ("a/**", "a-b", '0'),
        ("a/**", "ac", '0'),
        ("a/**", "{a,b}", '0'),
        ("a/**", "[a]", '0'),
        ("a/**", "a\\b", '0'),
        ("a/**", "a/", '1'),
        ("a/**", "/a", '0'),
        ("a/**", "a//b", '1'),
        ("a/**", "aa/bb", '0'),
        ("a/**/b", "", '0'),
        ("a/**/b", "a", '0'),
        ("a/**/b", "ab", '0'),
        ("a/**/b", "a/b", '1'),
        ("a/**/b", "a/b/c", '0'),
        ("a/**/b", "b", '0'),
        ("a/**/b", "abc/def", '0'),
        ("a/**/b", "é", '0'),
        ("a/**/b", "a/é", '0'),
        ("a/**/b", "é/a", '0'),
        ("a/**/b", "a-b", '0'),
        ("a/**/b", "ac", '0'),
        ("a/**/b", "{a,b}", '0'),
        ("a/**/b", "[a]", '0'),
        ("a/**/b", "a\\b", '0'),
        ("a/**/b", "a/", '0'),
        ("a/**/b", "/a", '0'),
        ("a/**/b", "a//b", '1'),
        ("a/**/b", "aa/bb", '0'),
        ("a/**/**/b", "", '0'),
        ("a/**/**/b", "a", '0'),
        ("a/**/**/b", "ab", '0'),
        ("a/**/**/b", "a/b", '1'),
        ("a/**/**/b", "a/b/c", '0'),
        ("a/**/**/b", "b", '0'),
        ("a/**/**/b", "abc/def", '0'),
        ("a/**/**/b", "é", '0'),
        ("a/**/**/b", "a/é", '0'),
        ("a/**/**/b", "é/a", '0'),
        ("a/**/**/b", "a-b", '0'),
        ("a/**/**/b", "ac", '0'),
        ("a/**/**/b", "{a,b}", '0'),
        ("a/**/**/b", "[a]", '0'),
        ("a/**/**/b", "a\\b", '0'),
        ("a/**/**/b", "a/", '0'),
        ("a/**/**/b", "/a", '0'),
        ("a/**/**/b", "a//b", '1'),
        ("a/**/**/b", "aa/bb", '0'),
        ("?", "", '0'),
        ("?", "a", '1'),
        ("?", "ab", '0'),
        ("?", "a/b", '0'),
        ("?", "a/b/c", '0'),
        ("?", "b", '1'),
        ("?", "abc/def", '0'),
        ("?", "é", '1'),
        ("?", "a/é", '0'),
        ("?", "é/a", '0'),
        ("?", "a-b", '0'),
        ("?", "ac", '0'),
        ("?", "{a,b}", '0'),
        ("?", "[a]", '0'),
        ("?", "a\\b", '0'),
        ("?", "a/", '0'),
        ("?", "/a", '0'),
        ("?", "a//b", '0'),
        ("?", "aa/bb", '0'),
        ("?*", "", '0'),
        ("?*", "a", '1'),
        ("?*", "ab", '1'),
        ("?*", "a/b", '0'),
        ("?*", "a/b/c", '0'),
        ("?*", "b", '1'),
        ("?*", "abc/def", '0'),
        ("?*", "é", '1'),
        ("?*", "a/é", '0'),
        ("?*", "é/a", '0'),
        ("?*", "a-b", '1'),
        ("?*", "ac", '1'),
        ("?*", "{a,b}", '1'),
        ("?*", "[a]", '1'),
        ("?*", "a\\b", '1'),
        ("?*", "a/", '0'),
        ("?*", "/a", '0'),
        ("?*", "a//b", '0'),
        ("?*", "aa/bb", '0'),
        ("[a-c]", "", '0'),
        ("[a-c]", "a", '1'),
        ("[a-c]", "ab", '0'),
        ("[a-c]", "a/b", '0'),
        ("[a-c]", "a/b/c", '0'),
        ("[a-c]", "b", '1'),
        ("[a-c]", "abc/def", '0'),
        ("[a-c]", "é", '0'),
        ("[a-c]", "a/é", '0'),
        ("[a-c]", "é/a", '0'),
        ("[a-c]", "a-b", '0'),
        ("[a-c]", "ac", '0'),
        ("[a-c]", "{a,b}", '0'),
        ("[a-c]", "[a]", '0'),
        ("[a-c]", "a\\b", '0'),
        ("[a-c]", "a/", '0'),
        ("[a-c]", "/a", '0'),
        ("[a-c]", "a//b", '0'),
        ("[a-c]", "aa/bb", '0'),
        ("[!a-c]", "", '0'),
        ("[!a-c]", "a", '0'),
        ("[!a-c]", "ab", '0'),
        ("[!a-c]", "a/b", '0'),
        ("[!a-c]", "a/b/c", '0'),
        ("[!a-c]", "b", '0'),
        ("[!a-c]", "abc/def", '0'),
        ("[!a-c]", "é", '0'),
        ("[!a-c]", "a/é", '0'),
        ("[!a-c]", "é/a", '0'),
        ("[!a-c]", "a-b", '0'),
        ("[!a-c]", "ac", '0'),
        ("[!a-c]", "{a,b}", '0'),
        ("[!a-c]", "[a]", '0'),
        ("[!a-c]", "a\\b", '0'),
        ("[!a-c]", "a/", '0'),
        ("[!a-c]", "/a", '0'),
        ("[!a-c]", "a//b", '0'),
        ("[!a-c]", "aa/bb", '0'),
        ("[^a-c]", "", '0'),
        ("[^a-c]", "a", '0'),
        ("[^a-c]", "ab", '0'),
        ("[^a-c]", "a/b", '0'),
        ("[^a-c]", "a/b/c", '0'),
        ("[^a-c]", "b", '0'),
        ("[^a-c]", "abc/def", '0'),
        ("[^a-c]", "é", '0'),
        ("[^a-c]", "a/é", '0'),
        ("[^a-c]", "é/a", '0'),
        ("[^a-c]", "a-b", '0'),
        ("[^a-c]", "ac", '0'),
        ("[^a-c]", "{a,b}", '0'),
        ("[^a-c]", "[a]", '0'),
        ("[^a-c]", "a\\b", '0'),
        ("[^a-c]", "a/", '0'),
        ("[^a-c]", "/a", '0'),
        ("[^a-c]", "a//b", '0'),
        ("[^a-c]", "aa/bb", '0'),
        ("[]a]", "", '0'),
        ("[]a]", "a", 'E'),
        ("[]a]", "ab", 'E'),
        ("[]a]", "a/b", 'E'),
        ("[]a]", "a/b/c", 'E'),
        ("[]a]", "b", 'E'),
        ("[]a]", "abc/def", 'E'),
        ("[]a]", "é", 'E'),
        ("[]a]", "a/é", 'E'),
        ("[]a]", "é/a", 'E'),
        ("[]a]", "a-b", 'E'),
        ("[]a]", "ac", 'E'),
        ("[]a]", "{a,b}", 'E'),
        ("[]a]", "[a]", 'E'),
        ("[]a]", "a\\b", 'E'),
        ("[]a]", "a/", 'E'),
        ("[]a]", "/a", 'E'),
        ("[]a]", "a//b", 'E'),
        ("[]a]", "aa/bb", 'E'),
        ("[a-", "", '0'),
        ("[a-", "a", 'E'),
        ("[a-", "ab", 'E'),
        ("[a-", "a/b", 'E'),
        ("[a-", "a/b/c", 'E'),
        ("[a-", "b", 'E'),
        ("[a-", "abc/def", 'E'),
        ("[a-", "é", 'E'),
        ("[a-", "a/é", 'E'),
        ("[a-", "é/a", 'E'),
        ("[a-", "a-b", 'E'),
        ("[a-", "ac", 'E'),
        ("[a-", "{a,b}", 'E'),
        ("[a-", "[a]", 'E'),
        ("[a-", "a\\b", 'E'),
        ("[a-", "a/", 'E'),
        ("[a-", "/a", 'E'),
        ("[a-", "a//b", 'E'),
        ("[a-", "aa/bb", 'E'),
        ("[a\\]", "", '0'),
        ("[a\\]", "a", 'E'),
        ("[a\\]", "ab", 'E'),
        ("[a\\]", "a/b", 'E'),
        ("[a\\]", "a/b/c", 'E'),
        ("[a\\]", "b", 'E'),
        ("[a\\]", "abc/def", 'E'),
        ("[a\\]", "é", 'E'),
        ("[a\\]", "a/é", 'E'),
        ("[a\\]", "é/a", 'E'),
        ("[a\\]", "a-b", 'E'),
        ("[a\\]", "ac", 'E'),
        ("[a\\]", "{a,b}", 'E'),
        ("[a\\]", "[a]", 'E'),
        ("[a\\]", "a\\b", 'E'),
        ("[a\\]", "a/", 'E'),
        ("[a\\]", "/a", 'E'),
        ("[a\\]", "a//b", 'E'),
        ("[a\\]", "aa/bb", 'E'),
        ("[[:alpha:]]", "", '0'),
        ("[[:alpha:]]", "a", '0'),
        ("[[:alpha:]]", "ab", '0'),
        ("[[:alpha:]]", "a/b", '0'),
        ("[[:alpha:]]", "a/b/c", '0'),
        ("[[:alpha:]]", "b", '0'),
        ("[[:alpha:]]", "abc/def", '0'),
        ("[[:alpha:]]", "é", '0'),
        ("[[:alpha:]]", "a/é", '0'),
        ("[[:alpha:]]", "é/a", '0'),
        ("[[:alpha:]]", "a-b", '0'),
        ("[[:alpha:]]", "ac", '0'),
        ("[[:alpha:]]", "{a,b}", '0'),
        ("[[:alpha:]]", "[a]", '0'),
        ("[[:alpha:]]", "a\\b", '0'),
        ("[[:alpha:]]", "a/", '0'),
        ("[[:alpha:]]", "/a", '0'),
        ("[[:alpha:]]", "a//b", '0'),
        ("[[:alpha:]]", "aa/bb", '0'),
        ("{a,b}", "", '0'),
        ("{a,b}", "a", '1'),
        ("{a,b}", "ab", '0'),
        ("{a,b}", "a/b", '0'),
        ("{a,b}", "a/b/c", '0'),
        ("{a,b}", "b", '1'),
        ("{a,b}", "abc/def", '0'),
        ("{a,b}", "é", '0'),
        ("{a,b}", "a/é", '0'),
        ("{a,b}", "é/a", '0'),
        ("{a,b}", "a-b", '0'),
        ("{a,b}", "ac", '0'),
        ("{a,b}", "{a,b}", '0'),
        ("{a,b}", "[a]", '0'),
        ("{a,b}", "a\\b", '0'),
        ("{a,b}", "a/", '0'),
        ("{a,b}", "/a", '0'),
        ("{a,b}", "a//b", '0'),
        ("{a,b}", "aa/bb", '0'),
        ("a{b,c}d", "", '0'),
        ("a{b,c}d", "a", '0'),
        ("a{b,c}d", "ab", '0'),
        ("a{b,c}d", "a/b", '0'),
        ("a{b,c}d", "a/b/c", '0'),
        ("a{b,c}d", "b", '0'),
        ("a{b,c}d", "abc/def", '0'),
        ("a{b,c}d", "é", '0'),
        ("a{b,c}d", "a/é", '0'),
        ("a{b,c}d", "é/a", '0'),
        ("a{b,c}d", "a-b", '0'),
        ("a{b,c}d", "ac", '0'),
        ("a{b,c}d", "{a,b}", '0'),
        ("a{b,c}d", "[a]", '0'),
        ("a{b,c}d", "a\\b", '0'),
        ("a{b,c}d", "a/", '0'),
        ("a{b,c}d", "/a", '0'),
        ("a{b,c}d", "a//b", '0'),
        ("a{b,c}d", "aa/bb", '0'),
        ("*.{go,ts}", "", '0'),
        ("*.{go,ts}", "a", '0'),
        ("*.{go,ts}", "ab", '0'),
        ("*.{go,ts}", "a/b", '0'),
        ("*.{go,ts}", "a/b/c", '0'),
        ("*.{go,ts}", "b", '0'),
        ("*.{go,ts}", "abc/def", '0'),
        ("*.{go,ts}", "é", '0'),
        ("*.{go,ts}", "a/é", '0'),
        ("*.{go,ts}", "é/a", '0'),
        ("*.{go,ts}", "a-b", '0'),
        ("*.{go,ts}", "ac", '0'),
        ("*.{go,ts}", "{a,b}", '0'),
        ("*.{go,ts}", "[a]", '0'),
        ("*.{go,ts}", "a\\b", '0'),
        ("*.{go,ts}", "a/", '0'),
        ("*.{go,ts}", "/a", '0'),
        ("*.{go,ts}", "a//b", '0'),
        ("*.{go,ts}", "aa/bb", '0'),
        ("{,a}", "", '1'),
        ("{,a}", "a", '1'),
        ("{,a}", "ab", '0'),
        ("{,a}", "a/b", '0'),
        ("{,a}", "a/b/c", '0'),
        ("{,a}", "b", '0'),
        ("{,a}", "abc/def", '0'),
        ("{,a}", "é", '0'),
        ("{,a}", "a/é", '0'),
        ("{,a}", "é/a", '0'),
        ("{,a}", "a-b", '0'),
        ("{,a}", "ac", '0'),
        ("{,a}", "{a,b}", '0'),
        ("{,a}", "[a]", '0'),
        ("{,a}", "a\\b", '0'),
        ("{,a}", "a/", '0'),
        ("{,a}", "/a", '0'),
        ("{,a}", "a//b", '0'),
        ("{,a}", "aa/bb", '0'),
        ("a{b", "", '0'),
        ("a{b", "a", 'E'),
        ("a{b", "ab", 'E'),
        ("a{b", "a/b", 'E'),
        ("a{b", "a/b/c", 'E'),
        ("a{b", "b", '0'),
        ("a{b", "abc/def", 'E'),
        ("a{b", "é", '0'),
        ("a{b", "a/é", 'E'),
        ("a{b", "é/a", '0'),
        ("a{b", "a-b", 'E'),
        ("a{b", "ac", 'E'),
        ("a{b", "{a,b}", '0'),
        ("a{b", "[a]", '0'),
        ("a{b", "a\\b", 'E'),
        ("a{b", "a/", 'E'),
        ("a{b", "/a", '0'),
        ("a{b", "a//b", 'E'),
        ("a{b", "aa/bb", 'E'),
        ("\\*", "", '0'),
        ("\\*", "a", '0'),
        ("\\*", "ab", '0'),
        ("\\*", "a/b", '0'),
        ("\\*", "a/b/c", '0'),
        ("\\*", "b", '0'),
        ("\\*", "abc/def", '0'),
        ("\\*", "é", '0'),
        ("\\*", "a/é", '0'),
        ("\\*", "é/a", '0'),
        ("\\*", "a-b", '0'),
        ("\\*", "ac", '0'),
        ("\\*", "{a,b}", '0'),
        ("\\*", "[a]", '0'),
        ("\\*", "a\\b", '0'),
        ("\\*", "a/", '0'),
        ("\\*", "/a", '0'),
        ("\\*", "a//b", '0'),
        ("\\*", "aa/bb", '0'),
        ("\\a", "", '0'),
        ("\\a", "a", '1'),
        ("\\a", "ab", '0'),
        ("\\a", "a/b", '0'),
        ("\\a", "a/b/c", '0'),
        ("\\a", "b", '0'),
        ("\\a", "abc/def", '0'),
        ("\\a", "é", '0'),
        ("\\a", "a/é", '0'),
        ("\\a", "é/a", '0'),
        ("\\a", "a-b", '0'),
        ("\\a", "ac", '0'),
        ("\\a", "{a,b}", '0'),
        ("\\a", "[a]", '0'),
        ("\\a", "a\\b", '0'),
        ("\\a", "a/", '0'),
        ("\\a", "/a", '0'),
        ("\\a", "a//b", '0'),
        ("\\a", "aa/bb", '0'),
        ("a\\", "", '0'),
        ("a\\", "a", '0'),
        ("a\\", "ab", 'E'),
        ("a\\", "a/b", 'E'),
        ("a\\", "a/b/c", 'E'),
        ("a\\", "b", '0'),
        ("a\\", "abc/def", 'E'),
        ("a\\", "é", '0'),
        ("a\\", "a/é", 'E'),
        ("a\\", "é/a", '0'),
        ("a\\", "a-b", 'E'),
        ("a\\", "ac", 'E'),
        ("a\\", "{a,b}", '0'),
        ("a\\", "[a]", '0'),
        ("a\\", "a\\b", 'E'),
        ("a\\", "a/", 'E'),
        ("a\\", "/a", '0'),
        ("a\\", "a//b", 'E'),
        ("a\\", "aa/bb", 'E'),
        ("**/*", "", '0'),
        ("**/*", "a", '1'),
        ("**/*", "ab", '1'),
        ("**/*", "a/b", '1'),
        ("**/*", "a/b/c", '1'),
        ("**/*", "b", '1'),
        ("**/*", "abc/def", '1'),
        ("**/*", "é", '1'),
        ("**/*", "a/é", '1'),
        ("**/*", "é/a", '1'),
        ("**/*", "a-b", '1'),
        ("**/*", "ac", '1'),
        ("**/*", "{a,b}", '1'),
        ("**/*", "[a]", '1'),
        ("**/*", "a\\b", '1'),
        ("**/*", "a/", '1'),
        ("**/*", "/a", '1'),
        ("**/*", "a//b", '1'),
        ("**/*", "aa/bb", '1'),
        ("**/a/**", "", '0'),
        ("**/a/**", "a", '1'),
        ("**/a/**", "ab", '0'),
        ("**/a/**", "a/b", '1'),
        ("**/a/**", "a/b/c", '1'),
        ("**/a/**", "b", '0'),
        ("**/a/**", "abc/def", '0'),
        ("**/a/**", "é", '0'),
        ("**/a/**", "a/é", '1'),
        ("**/a/**", "é/a", '1'),
        ("**/a/**", "a-b", '0'),
        ("**/a/**", "ac", '0'),
        ("**/a/**", "{a,b}", '0'),
        ("**/a/**", "[a]", '0'),
        ("**/a/**", "a\\b", '0'),
        ("**/a/**", "a/", '1'),
        ("**/a/**", "/a", '1'),
        ("**/a/**", "a//b", '1'),
        ("**/a/**", "aa/bb", '0'),
        ("src/**/*.ts", "", '0'),
        ("src/**/*.ts", "a", '0'),
        ("src/**/*.ts", "ab", '0'),
        ("src/**/*.ts", "a/b", '0'),
        ("src/**/*.ts", "a/b/c", '0'),
        ("src/**/*.ts", "b", '0'),
        ("src/**/*.ts", "abc/def", '0'),
        ("src/**/*.ts", "é", '0'),
        ("src/**/*.ts", "a/é", '0'),
        ("src/**/*.ts", "é/a", '0'),
        ("src/**/*.ts", "a-b", '0'),
        ("src/**/*.ts", "ac", '0'),
        ("src/**/*.ts", "{a,b}", '0'),
        ("src/**/*.ts", "[a]", '0'),
        ("src/**/*.ts", "a\\b", '0'),
        ("src/**/*.ts", "a/", '0'),
        ("src/**/*.ts", "/a", '0'),
        ("src/**/*.ts", "a//b", '0'),
        ("src/**/*.ts", "aa/bb", '0'),
        ("*/*", "", '0'),
        ("*/*", "a", '0'),
        ("*/*", "ab", '0'),
        ("*/*", "a/b", '1'),
        ("*/*", "a/b/c", '0'),
        ("*/*", "b", '0'),
        ("*/*", "abc/def", '1'),
        ("*/*", "é", '0'),
        ("*/*", "a/é", '1'),
        ("*/*", "é/a", '1'),
        ("*/*", "a-b", '0'),
        ("*/*", "ac", '0'),
        ("*/*", "{a,b}", '0'),
        ("*/*", "[a]", '0'),
        ("*/*", "a\\b", '0'),
        ("*/*", "a/", '1'),
        ("*/*", "/a", '1'),
        ("*/*", "a//b", '0'),
        ("*/*", "aa/bb", '1'),
        ("*/**/*", "", '0'),
        ("*/**/*", "a", '0'),
        ("*/**/*", "ab", '0'),
        ("*/**/*", "a/b", '1'),
        ("*/**/*", "a/b/c", '1'),
        ("*/**/*", "b", '0'),
        ("*/**/*", "abc/def", '1'),
        ("*/**/*", "é", '0'),
        ("*/**/*", "a/é", '1'),
        ("*/**/*", "é/a", '1'),
        ("*/**/*", "a-b", '0'),
        ("*/**/*", "ac", '0'),
        ("*/**/*", "{a,b}", '0'),
        ("*/**/*", "[a]", '0'),
        ("*/**/*", "a\\b", '0'),
        ("*/**/*", "a/", '0'),
        ("*/**/*", "/a", '1'),
        ("*/**/*", "a//b", '1'),
        ("*/**/*", "aa/bb", '1'),
        ("[]", "", '0'),
        ("[]", "a", 'E'),
        ("[]", "ab", 'E'),
        ("[]", "a/b", 'E'),
        ("[]", "a/b/c", 'E'),
        ("[]", "b", 'E'),
        ("[]", "abc/def", 'E'),
        ("[]", "é", 'E'),
        ("[]", "a/é", 'E'),
        ("[]", "é/a", 'E'),
        ("[]", "a-b", 'E'),
        ("[]", "ac", 'E'),
        ("[]", "{a,b}", 'E'),
        ("[]", "[a]", 'E'),
        ("[]", "a\\b", 'E'),
        ("[]", "a/", 'E'),
        ("[]", "/a", 'E'),
        ("[]", "a//b", 'E'),
        ("[]", "aa/bb", 'E'),
        ("[!]a]", "", '0'),
        ("[!]a]", "a", 'E'),
        ("[!]a]", "ab", 'E'),
        ("[!]a]", "a/b", 'E'),
        ("[!]a]", "a/b/c", 'E'),
        ("[!]a]", "b", 'E'),
        ("[!]a]", "abc/def", 'E'),
        ("[!]a]", "é", 'E'),
        ("[!]a]", "a/é", 'E'),
        ("[!]a]", "é/a", 'E'),
        ("[!]a]", "a-b", 'E'),
        ("[!]a]", "ac", 'E'),
        ("[!]a]", "{a,b}", 'E'),
        ("[!]a]", "[a]", 'E'),
        ("[!]a]", "a\\b", 'E'),
        ("[!]a]", "a/", 'E'),
        ("[!]a]", "/a", 'E'),
        ("[!]a]", "a//b", 'E'),
        ("[!]a]", "aa/bb", 'E'),
        ("a{b,{c,d}}e", "", '0'),
        ("a{b,{c,d}}e", "a", '0'),
        ("a{b,{c,d}}e", "ab", '0'),
        ("a{b,{c,d}}e", "a/b", '0'),
        ("a{b,{c,d}}e", "a/b/c", '0'),
        ("a{b,{c,d}}e", "b", '0'),
        ("a{b,{c,d}}e", "abc/def", '0'),
        ("a{b,{c,d}}e", "é", '0'),
        ("a{b,{c,d}}e", "a/é", '0'),
        ("a{b,{c,d}}e", "é/a", '0'),
        ("a{b,{c,d}}e", "a-b", '0'),
        ("a{b,{c,d}}e", "ac", '0'),
        ("a{b,{c,d}}e", "{a,b}", '0'),
        ("a{b,{c,d}}e", "[a]", '0'),
        ("a{b,{c,d}}e", "a\\b", '0'),
        ("a{b,{c,d}}e", "a/", '0'),
        ("a{b,{c,d}}e", "/a", '0'),
        ("a{b,{c,d}}e", "a//b", '0'),
        ("a{b,{c,d}}e", "aa/bb", '0'),
        ("**/{a,b}/*", "", '0'),
        ("**/{a,b}/*", "a", '0'),
        ("**/{a,b}/*", "ab", '0'),
        ("**/{a,b}/*", "a/b", '1'),
        ("**/{a,b}/*", "a/b/c", '1'),
        ("**/{a,b}/*", "b", '0'),
        ("**/{a,b}/*", "abc/def", '0'),
        ("**/{a,b}/*", "é", '0'),
        ("**/{a,b}/*", "a/é", '1'),
        ("**/{a,b}/*", "é/a", '0'),
        ("**/{a,b}/*", "a-b", '0'),
        ("**/{a,b}/*", "ac", '0'),
        ("**/{a,b}/*", "{a,b}", '0'),
        ("**/{a,b}/*", "[a]", '0'),
        ("**/{a,b}/*", "a\\b", '0'),
        ("**/{a,b}/*", "a/", '1'),
        ("**/{a,b}/*", "/a", '0'),
        ("**/{a,b}/*", "a//b", '0'),
        ("**/{a,b}/*", "aa/bb", '0'),
        ("?[a-z]*", "", '0'),
        ("?[a-z]*", "a", '0'),
        ("?[a-z]*", "ab", '1'),
        ("?[a-z]*", "a/b", '0'),
        ("?[a-z]*", "a/b/c", '0'),
        ("?[a-z]*", "b", '0'),
        ("?[a-z]*", "abc/def", '0'),
        ("?[a-z]*", "é", '0'),
        ("?[a-z]*", "a/é", '0'),
        ("?[a-z]*", "é/a", '0'),
        ("?[a-z]*", "a-b", '0'),
        ("?[a-z]*", "ac", '1'),
        ("?[a-z]*", "{a,b}", '1'),
        ("?[a-z]*", "[a]", '1'),
        ("?[a-z]*", "a\\b", '0'),
        ("?[a-z]*", "a/", '0'),
        ("?[a-z]*", "/a", '0'),
        ("?[a-z]*", "a//b", '0'),
        ("?[a-z]*", "aa/bb", '0'),
        ("é/*", "", '0'),
        ("é/*", "a", '0'),
        ("é/*", "ab", '0'),
        ("é/*", "a/b", '0'),
        ("é/*", "a/b/c", '0'),
        ("é/*", "b", '0'),
        ("é/*", "abc/def", '0'),
        ("é/*", "é", '0'),
        ("é/*", "a/é", '0'),
        ("é/*", "é/a", '1'),
        ("é/*", "a-b", '0'),
        ("é/*", "ac", '0'),
        ("é/*", "{a,b}", '0'),
        ("é/*", "[a]", '0'),
        ("é/*", "a\\b", '0'),
        ("é/*", "a/", '0'),
        ("é/*", "/a", '0'),
        ("é/*", "a//b", '0'),
        ("é/*", "aa/bb", '0'),
        ("*/é", "", '0'),
        ("*/é", "a", '0'),
        ("*/é", "ab", '0'),
        ("*/é", "a/b", '0'),
        ("*/é", "a/b/c", '0'),
        ("*/é", "b", '0'),
        ("*/é", "abc/def", '0'),
        ("*/é", "é", '0'),
        ("*/é", "a/é", '1'),
        ("*/é", "é/a", '0'),
        ("*/é", "a-b", '0'),
        ("*/é", "ac", '0'),
        ("*/é", "{a,b}", '0'),
        ("*/é", "[a]", '0'),
        ("*/é", "a\\b", '0'),
        ("*/é", "a/", '0'),
        ("*/é", "/a", '0'),
        ("*/é", "a//b", '0'),
        ("*/é", "aa/bb", '0'),
        ("a/**/", "", '0'),
        ("a/**/", "a", '1'),
        ("a/**/", "ab", '0'),
        ("a/**/", "a/b", '0'),
        ("a/**/", "a/b/c", '0'),
        ("a/**/", "b", '0'),
        ("a/**/", "abc/def", '0'),
        ("a/**/", "é", '0'),
        ("a/**/", "a/é", '0'),
        ("a/**/", "é/a", '0'),
        ("a/**/", "a-b", '0'),
        ("a/**/", "ac", '0'),
        ("a/**/", "{a,b}", '0'),
        ("a/**/", "[a]", '0'),
        ("a/**/", "a\\b", '0'),
        ("a/**/", "a/", '1'),
        ("a/**/", "/a", '0'),
        ("a/**/", "a//b", '0'),
        ("a/**/", "aa/bb", '0'),
        ("**/", "", '1'),
        ("**/", "a", '0'),
        ("**/", "ab", '0'),
        ("**/", "a/b", '0'),
        ("**/", "a/b/c", '0'),
        ("**/", "b", '0'),
        ("**/", "abc/def", '0'),
        ("**/", "é", '0'),
        ("**/", "a/é", '0'),
        ("**/", "é/a", '0'),
        ("**/", "a-b", '0'),
        ("**/", "ac", '0'),
        ("**/", "{a,b}", '0'),
        ("**/", "[a]", '0'),
        ("**/", "a\\b", '0'),
        ("**/", "a/", '1'),
        ("**/", "/a", '0'),
        ("**/", "a//b", '0'),
        ("**/", "aa/bb", '0'),
        ("/**", "", '1'),
        ("/**", "a", '0'),
        ("/**", "ab", '0'),
        ("/**", "a/b", '0'),
        ("/**", "a/b/c", '0'),
        ("/**", "b", '0'),
        ("/**", "abc/def", '0'),
        ("/**", "é", '0'),
        ("/**", "a/é", '0'),
        ("/**", "é/a", '0'),
        ("/**", "a-b", '0'),
        ("/**", "ac", '0'),
        ("/**", "{a,b}", '0'),
        ("/**", "[a]", '0'),
        ("/**", "a\\b", '0'),
        ("/**", "a/", '0'),
        ("/**", "/a", '1'),
        ("/**", "a//b", '0'),
        ("/**", "aa/bb", '0'),
        ("/*", "", '0'),
        ("/*", "a", '0'),
        ("/*", "ab", '0'),
        ("/*", "a/b", '0'),
        ("/*", "a/b/c", '0'),
        ("/*", "b", '0'),
        ("/*", "abc/def", '0'),
        ("/*", "é", '0'),
        ("/*", "a/é", '0'),
        ("/*", "é/a", '0'),
        ("/*", "a-b", '0'),
        ("/*", "ac", '0'),
        ("/*", "{a,b}", '0'),
        ("/*", "[a]", '0'),
        ("/*", "a\\b", '0'),
        ("/*", "a/", '0'),
        ("/*", "/a", '1'),
        ("/*", "a//b", '0'),
        ("/*", "aa/bb", '0'),
        ("**a", "", '0'),
        ("**a", "a", '1'),
        ("**a", "ab", '0'),
        ("**a", "a/b", '0'),
        ("**a", "a/b/c", '0'),
        ("**a", "b", '0'),
        ("**a", "abc/def", '0'),
        ("**a", "é", '0'),
        ("**a", "a/é", '0'),
        ("**a", "é/a", '0'),
        ("**a", "a-b", '0'),
        ("**a", "ac", '0'),
        ("**a", "{a,b}", '0'),
        ("**a", "[a]", '0'),
        ("**a", "a\\b", '0'),
        ("**a", "a/", '0'),
        ("**a", "/a", '0'),
        ("**a", "a//b", '0'),
        ("**a", "aa/bb", '0'),
        ("a**", "", '0'),
        ("a**", "a", '1'),
        ("a**", "ab", '1'),
        ("a**", "a/b", '0'),
        ("a**", "a/b/c", '0'),
        ("a**", "b", '0'),
        ("a**", "abc/def", '0'),
        ("a**", "é", '0'),
        ("a**", "a/é", '0'),
        ("a**", "é/a", '0'),
        ("a**", "a-b", '1'),
        ("a**", "ac", '1'),
        ("a**", "{a,b}", '0'),
        ("a**", "[a]", '0'),
        ("a**", "a\\b", '1'),
        ("a**", "a/", '0'),
        ("a**", "/a", '0'),
        ("a**", "a//b", '0'),
        ("a**", "aa/bb", '0'),
        ("*a*", "", '0'),
        ("*a*", "a", '1'),
        ("*a*", "ab", '1'),
        ("*a*", "a/b", '0'),
        ("*a*", "a/b/c", '0'),
        ("*a*", "b", '0'),
        ("*a*", "abc/def", '0'),
        ("*a*", "é", '0'),
        ("*a*", "a/é", '0'),
        ("*a*", "é/a", '0'),
        ("*a*", "a-b", '1'),
        ("*a*", "ac", '1'),
        ("*a*", "{a,b}", '1'),
        ("*a*", "[a]", '1'),
        ("*a*", "a\\b", '1'),
        ("*a*", "a/", '0'),
        ("*a*", "/a", '0'),
        ("*a*", "a//b", '0'),
        ("*a*", "aa/bb", '0'),
        ("{a,b}{c,d}", "", '0'),
        ("{a,b}{c,d}", "a", '0'),
        ("{a,b}{c,d}", "ab", '0'),
        ("{a,b}{c,d}", "a/b", '0'),
        ("{a,b}{c,d}", "a/b/c", '0'),
        ("{a,b}{c,d}", "b", '0'),
        ("{a,b}{c,d}", "abc/def", '0'),
        ("{a,b}{c,d}", "é", '0'),
        ("{a,b}{c,d}", "a/é", '0'),
        ("{a,b}{c,d}", "é/a", '0'),
        ("{a,b}{c,d}", "a-b", '0'),
        ("{a,b}{c,d}", "ac", '1'),
        ("{a,b}{c,d}", "{a,b}", '0'),
        ("{a,b}{c,d}", "[a]", '0'),
        ("{a,b}{c,d}", "a\\b", '0'),
        ("{a,b}{c,d}", "a/", '0'),
        ("{a,b}{c,d}", "/a", '0'),
        ("{a,b}{c,d}", "a//b", '0'),
        ("{a,b}{c,d}", "aa/bb", '0'),
        ("[a-]", "", '0'),
        ("[a-]", "a", '1'),
        ("[a-]", "ab", '0'),
        ("[a-]", "a/b", '0'),
        ("[a-]", "a/b/c", '0'),
        ("[a-]", "b", '0'),
        ("[a-]", "abc/def", '0'),
        ("[a-]", "é", '0'),
        ("[a-]", "a/é", '0'),
        ("[a-]", "é/a", '0'),
        ("[a-]", "a-b", '0'),
        ("[a-]", "ac", '0'),
        ("[a-]", "{a,b}", '0'),
        ("[a-]", "[a]", '0'),
        ("[a-]", "a\\b", '0'),
        ("[a-]", "a/", '0'),
        ("[a-]", "/a", '0'),
        ("[a-]", "a//b", '0'),
        ("[a-]", "aa/bb", '0'),
        ("[--z]", "", '0'),
        ("[--z]", "a", '1'),
        ("[--z]", "ab", '0'),
        ("[--z]", "a/b", '0'),
        ("[--z]", "a/b/c", '0'),
        ("[--z]", "b", '1'),
        ("[--z]", "abc/def", '0'),
        ("[--z]", "é", '0'),
        ("[--z]", "a/é", '0'),
        ("[--z]", "é/a", '0'),
        ("[--z]", "a-b", '0'),
        ("[--z]", "ac", '0'),
        ("[--z]", "{a,b}", '0'),
        ("[--z]", "[a]", '0'),
        ("[--z]", "a\\b", '0'),
        ("[--z]", "a/", '0'),
        ("[--z]", "/a", '0'),
        ("[--z]", "a//b", '0'),
        ("[--z]", "aa/bb", '0'),
        ("[!]", "", '0'),
        ("[!]", "a", 'E'),
        ("[!]", "ab", 'E'),
        ("[!]", "a/b", 'E'),
        ("[!]", "a/b/c", 'E'),
        ("[!]", "b", 'E'),
        ("[!]", "abc/def", 'E'),
        ("[!]", "é", 'E'),
        ("[!]", "a/é", 'E'),
        ("[!]", "é/a", 'E'),
        ("[!]", "a-b", 'E'),
        ("[!]", "ac", 'E'),
        ("[!]", "{a,b}", 'E'),
        ("[!]", "[a]", 'E'),
        ("[!]", "a\\b", 'E'),
        ("[!]", "a/", 'E'),
        ("[!]", "/a", 'E'),
        ("[!]", "a//b", 'E'),
        ("[!]", "aa/bb", 'E'),
        ("\\[]", "", '0'),
        ("\\[]", "a", '0'),
        ("\\[]", "ab", '0'),
        ("\\[]", "a/b", '0'),
        ("\\[]", "a/b/c", '0'),
        ("\\[]", "b", '0'),
        ("\\[]", "abc/def", '0'),
        ("\\[]", "é", '0'),
        ("\\[]", "a/é", '0'),
        ("\\[]", "é/a", '0'),
        ("\\[]", "a-b", '0'),
        ("\\[]", "ac", '0'),
        ("\\[]", "{a,b}", '0'),
        ("\\[]", "[a]", '0'),
        ("\\[]", "a\\b", '0'),
        ("\\[]", "a/", '0'),
        ("\\[]", "/a", '0'),
        ("\\[]", "a//b", '0'),
        ("\\[]", "aa/bb", '0'),
    ];

    #[test]
    fn doublestar_matches_golden_matrix() {
        for (pattern, name, want) in GOLDEN_MATRIX {
            let got = match match_doublestar_checked(pattern, name) {
                Ok(true) => '1',
                Ok(false) => '0',
                Err(_) => 'E',
            };
            assert_eq!(got, *want, "pattern {:?} name {:?}", pattern, name);
        }
    }

    #[test]
    fn a_bracket_class_reads_ranges_negation_and_its_own_end() {
        type ClassCase = (&'static str, char, Option<(&'static str, bool)>);
        let cases: &[ClassCase] = &[
            ("abc]tail", 'b', Some(("tail", false))),
            ("abc]tail", 'z', Some(("tail", true))),
            ("^abc]tail", 'b', Some(("tail", true))),
            ("^abc]tail", 'z', Some(("tail", false))),
            ("a-c]tail", 'c', Some(("tail", false))),
            ("a-c]tail", 'd', Some(("tail", true))),
            ("0123456789-]tail", 'a', None),
            ("-]tail", '-', None),
            ("a-]tail", 'a', None),
            ("]a]tail", 'a', None),
        ];
        for (chunk, rune, want) in cases {
            assert_eq!(
                scan_bracket_class(chunk, *rune, false),
                *want,
                "class [{chunk}] against {rune:?}"
            );
        }
    }

    #[test]
    fn an_unterminated_or_empty_class_is_a_bad_pattern() {
        for bad in ["abc", "", "^", "^abc", "a-", "\\"] {
            assert!(
                scan_bracket_class(bad, 'a', false).is_none(),
                "class [{bad}] must be rejected"
            );
        }
        assert!(match_filepath("x[abc", "xa").is_err());
        assert!(match_filepath("x[^]", "xa").is_err());
    }

    #[test]
    fn a_class_reads_its_rune_only_while_the_chunk_can_win() {
        assert_eq!(class_rune("ab", false), ('a', 1));
        assert_eq!(class_rune("", false), ('\u{FFFD}', 1));
        assert_eq!(class_rune("ab", true), ('\u{FFFD}', 0));
        assert_eq!(class_rune("🙂x", false), ('🙂', 4));
    }
}
