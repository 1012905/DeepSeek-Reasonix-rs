//! Go `path/filepath` semantics the deny lists are anchored to: lexical
//! cleaning, join, split, and relative paths (reference: go/src/path/filepath
//! Clean, Join, Dir, Base, Split, Rel, IsAbs).
//!
//! Comparisons are byte-wise like Go, with the volume handled so a Windows
//! drive or UNC prefix survives cleaning. `Core/crates/tools/src/builtin/pathgo.rs`
//! carries the same algorithm for the tool confinement checks; this is the
//! leaf-crate copy the credential boundary reads, so the two must stay one
//! behaviour and are both tested against Go's table.

#![forbid(unsafe_code)]

/// Go `filepath.Separator` for the build target.
#[inline]
pub fn separator() -> char {
    if cfg!(windows) { '\\' } else { '/' }
}

/// Go `filepath.IsPathSeparator`: both spellings count on Windows.
#[inline]
pub fn is_path_separator(b: u8) -> bool {
    if cfg!(windows) {
        b == b'/' || b == b'\\'
    } else {
        b == b'/'
    }
}

/// Go `filepath.VolumeNameLen`: drive letter or UNC prefix length. POSIX
/// names carry no volume, so the Windows forms are compile-time dead there.
/// Device prefixes (`\\?\`, `\\.\`, `\??\`) are not modelled; [`resolve_links`]
/// strips one before a canonical path reaches the functions here.
pub fn volume_name_len(path: &str) -> usize {
    if cfg!(unix) {
        return 0;
    }
    let b = path.as_bytes();
    if b.len() >= 2 && b[1] == b':' {
        return 2;
    }
    if b.is_empty() || !is_path_separator(b[0]) {
        return 0;
    }
    if b.len() >= 2 && is_path_separator(b[1]) {
        return valid_volume_name_len(path, unc_len(path, 2));
    }
    0
}

/// Go `validVolumeNameLen`: a `..` component inside the volume makes it no
/// volume at all.
fn valid_volume_name_len(path: &str, n: usize) -> usize {
    if path[..n]
        .split(|c: char| is_path_separator(c as u32 as u8))
        .any(|part| part == "..")
    {
        return 0;
    }
    n
}

/// Go `uncLen`: the volume ends at the separator closing host and share.
fn unc_len(path: &str, prefix_len: usize) -> usize {
    let mut count = 0usize;
    for (i, &ch) in path.as_bytes().iter().enumerate().skip(prefix_len) {
        if is_path_separator(ch) {
            count += 1;
            if count == 2 {
                return i;
            }
        }
    }
    path.len()
}

/// Go `filepath.VolumeName`.
pub fn volume_name(path: &str) -> &str {
    let n = volume_name_len(path);
    &path[..n]
}

/// Go `filepath.Clean`: purely lexical, separator-aware, volume-preserving.
pub fn clean(path: &str) -> String {
    let original = path.as_bytes();
    let vol_len = volume_name_len(path);
    let rest = &original[vol_len..];
    if rest.is_empty() {
        if vol_len > 1 && is_path_separator(original[0]) && is_path_separator(original[1]) {
            return from_slash(path);
        }
        return format!("{path}.");
    }
    let rooted = is_path_separator(rest[0]);

    // Go's lazybuf counts w over the appended body only; the volume is
    // spliced back at string time, so every offset below is body-relative.
    let sep = separator() as u8;
    let mut out: Vec<u8> = Vec::with_capacity(rest.len());
    let mut w = 0usize;
    let mut dotdot = 0usize;
    let mut r = 0usize;
    if rooted {
        out.push(sep);
        w = 1;
        r = 1;
        dotdot = 1;
    }
    let n = rest.len();
    while r < n {
        if is_empty_element(rest, r) {
            r += 1;
        } else if is_parent_element(rest, r) {
            r += 2;
            if w > dotdot {
                w -= 1;
                while w > dotdot && !is_path_separator(out[w]) {
                    w -= 1;
                }
                out.truncate(w);
            } else if !rooted {
                if w > 0 {
                    out.push(sep);
                    w += 1;
                }
                out.extend_from_slice(b"..");
                w += 2;
                dotdot = w;
            }
        } else {
            if needs_separator(rooted, w) {
                out.push(sep);
                w += 1;
            }
            while r < n && !is_path_separator(rest[r]) {
                out.push(rest[r]);
                w += 1;
                r += 1;
            }
        }
    }
    if w == 0 {
        out.push(b'.');
    }
    from_slash(&format!(
        "{}{}",
        String::from_utf8_lossy(&original[..vol_len]),
        String::from_utf8_lossy(&out)
    ))
}

/// A separator, or a `.` that stands alone as one element: both drop out of the
/// cleaned body without touching the preceding element.
fn is_empty_element(rest: &[u8], r: usize) -> bool {
    let Some(&ch) = rest.get(r) else {
        return false;
    };
    is_path_separator(ch) || (ch == b'.' && (r + 1 == rest.len() || is_path_separator(rest[r + 1])))
}

/// A `..` element: two dots that end the component they start.
fn is_parent_element(rest: &[u8], r: usize) -> bool {
    let n = rest.len();
    let Some(&first) = rest.get(r) else {
        return false;
    };
    first == b'.'
        && r + 1 < n
        && rest[r + 1] == b'.'
        && (r + 2 == n || is_path_separator(rest[r + 2]))
}

/// The body already holds a root separator (or nothing) before `w`, so the next
/// element needs one written.
fn needs_separator(rooted: bool, w: usize) -> bool {
    (rooted && w != 1) || (!rooted && w != 0)
}

/// Go `filepath.IsAbs`. A leading double separator with a volume is absolute
/// whatever follows it; a drive needs its own separator after the colon.
pub fn is_abs(path: &str) -> bool {
    let b = path.as_bytes();
    if cfg!(unix) {
        return !b.is_empty() && is_path_separator(b[0]);
    }
    let vol = volume_name_len(path);
    if vol == 0 {
        return false;
    }
    if b.len() >= 2 && is_path_separator(b[0]) && is_path_separator(b[1]) {
        return true;
    }
    let rest = &b[vol..];
    !rest.is_empty() && is_path_separator(rest[0])
}

/// Go `filepath.Abs`: an absolute path is cleaned, a relative one joined onto
/// the process working directory.
pub fn abs_path(path: &str) -> std::io::Result<String> {
    if is_abs(path) {
        return Ok(clean(path));
    }
    let wd = std::env::current_dir()?;
    Ok(join(&[&wd.to_string_lossy(), path]))
}

/// Go `filepath.EvalSymlinks`, keeping the raw spelling when resolution fails.
/// The Win32 call artifact is stripped: an extended path names no route an OS
/// sandbox recognises, and it never equals the stored spelling of the same tree.
pub fn resolve_links(raw: &str) -> String {
    match std::fs::canonicalize(raw) {
        Ok(real) => strip_extended_prefix(&real.to_string_lossy()),
        Err(_) => raw.to_owned(),
    }
}

/// The extended-path prefixes [`resolve_links`] can answer with: a UNC root
/// keeps its `\\host\share` spelling, a device root loses the prefix entirely.
pub fn strip_extended_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    for prefix in [r"\\?\", r"\\.\", r"\??\"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            return rest.to_owned();
        }
    }
    path.to_owned()
}

/// Go `filepath.Join`: empty elements dropped, result cleaned, nothing at all
/// yields the empty string rather than a cleaned ".".
pub fn join(parts: &[&str]) -> String {
    let non_empty: Vec<&str> = parts.iter().filter(|p| !p.is_empty()).copied().collect();
    if non_empty.is_empty() {
        return String::new();
    }
    clean(&non_empty.join(&separator().to_string()))
}

/// Go `filepath.Dir` — the cleaned parent, never the cleaned child. A UNC
/// volume whose parent is empty names the volume itself, not the cwd.
pub fn dir(path: &str) -> String {
    let vol = volume_name(path);
    let vol_len = vol.len();
    let b = path.as_bytes();
    let mut i = path.len();
    while i > vol_len && !is_path_separator(b[i - 1]) {
        i -= 1;
    }
    let d = clean(&path[vol_len..i]);
    if d == "." && vol_len > 2 {
        return vol.to_owned();
    }
    format!("{vol}{d}")
}

/// Go `filepath.Base` — the last component; `""` and an all-separator path
/// answer the way Go does (`.`, and the separator for a root).
pub fn base(path: &str) -> String {
    if path.is_empty() {
        return String::from(".");
    }
    let b = path.as_bytes();
    let mut end = path.len();
    while end > 0 && is_path_separator(b[end - 1]) {
        end -= 1;
    }
    let vol_len = volume_name_len(&path[..end]);
    let body = &path[vol_len..end];
    let bb = body.as_bytes();
    let mut i = body.len();
    while i > 0 && !is_path_separator(bb[i - 1]) {
        i -= 1;
    }
    let tail = &body[i..];
    if tail.is_empty() {
        return separator().to_string();
    }
    String::from(tail)
}

/// A Rel failure: the two sides cannot be made relative (volume mismatch, or
/// one side rooted and the other not).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelError;

/// Go `filepath.Rel`, component-wise. Volume and component comparisons fold
/// case on case-insensitive platforms, like Go's `sameWord`.
pub fn rel(basepath: &str, targpath: &str) -> Result<String, RelError> {
    let fold = cfg!(windows) || cfg!(target_os = "macos");
    let same_word = |a: &str, b: &str| (fold && a.eq_ignore_ascii_case(b)) || a == b;
    let base_vol = volume_name(basepath).to_owned();
    let targ_vol = volume_name(targpath).to_owned();
    let mut base = clean(basepath);
    let mut targ = clean(targpath);
    let vol_same = same_word(&targ_vol, &base_vol);
    if vol_same {
        base = base[base_vol.len()..].to_owned();
        targ = targ[targ_vol.len()..].to_owned();
    }
    if same_word(&targ, &base) {
        return Ok(String::from("."));
    }
    if base == "." {
        base = String::new();
    }
    let base_slashed = starts_with_separator(&base);
    let targ_slashed = starts_with_separator(&targ);
    if base_slashed != targ_slashed || !vol_same {
        return Err(RelError);
    }
    let base_parts = components(&base, base_slashed);
    let targ_parts = components(&targ, targ_slashed);
    let mut k = 0usize;
    while k < base_parts.len() && k < targ_parts.len() && same_word(base_parts[k], targ_parts[k]) {
        k += 1;
    }
    let ups = base_parts.len() - k;
    let tail = targ_parts[k..].join(&separator().to_string());
    let mut out = Vec::with_capacity(ups);
    for _ in 0..ups {
        out.push("..".to_owned());
    }
    if !tail.is_empty() {
        out.push(tail);
    }
    if out.is_empty() {
        return Ok(String::from("."));
    }
    Ok(out.join(&separator().to_string()))
}

fn starts_with_separator(s: &str) -> bool {
    !s.is_empty() && is_path_separator(s.as_bytes()[0])
}

fn components(path: &str, rooted: bool) -> Vec<&str> {
    let start = if rooted && !path.is_empty() { 1 } else { 0 };
    let body = &path[start..];
    if body.is_empty() {
        return Vec::new();
    }
    body.split(separator()).filter(|c| !c.is_empty()).collect()
}

/// Go `filepath.FromSlash`.
pub fn from_slash(path: &str) -> String {
    if cfg!(windows) {
        path.replace('/', "\\")
    } else {
        String::from(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expectations are written with slashes and put through `from_slash`, so
    /// one table holds under either separator instead of asserting one platform.
    fn want(slash: &str) -> String {
        from_slash(slash)
    }

    #[test]
    fn clean_collapses_dots_and_redundant_separators() {
        let table: &[(&str, &str)] = &[
            ("/a/../b", "/b"),
            ("/a/b/../c", "/a/c"),
            ("/a/./b", "/a/b"),
            ("/a//b", "/a/b"),
            ("/", "/"),
            ("", "."),
            (".", "."),
            ("..", ".."),
            ("a", "a"),
            ("./a", "a"),
            ("/a/b/", "/a/b"),
            ("/..", "/"),
            ("/../a", "/a"),
            ("/a/../../b", "/b"),
            ("/a/b/c/../../d", "/a/d"),
        ];
        for (input, expected) in table {
            assert_eq!(clean(input), want(expected), "Clean({input:?})");
        }
    }

    #[test]
    fn dir_and_base_split_the_last_component() {
        let table: &[(&str, &str, &str)] = &[
            ("/a/b", "/a", "b"),
            ("/a/b/", "/a/b", "b"),
            ("/", "/", "/"),
            ("", ".", "."),
            ("a", ".", "a"),
            ("../a", "..", "a"),
            ("/..", "/", ".."),
            ("/a/../../b", "/", "b"),
        ];
        for (input, d, b) in table {
            assert_eq!(dir(input), want(d), "Dir({input:?})");
            assert_eq!(base(input), want(b), "Base({input:?})");
        }
    }

    #[test]
    fn join_drops_empty_elements_and_cleans() {
        assert_eq!(join(&["/home/me", ".ssh"]), want("/home/me/.ssh"));
        assert_eq!(
            join(&["/home/me", ".config", "gcloud", "credentials.db"]),
            want("/home/me/.config/gcloud/credentials.db")
        );
        assert_eq!(join(&["home", "", "x"]), want("home/x"));
        assert_eq!(join(&[]), "");
        assert_eq!(join(&["", ""]), "");
        assert_eq!(join(&["/home/me", "/.ssh"]), want("/home/me/.ssh"));
    }

    #[test]
    fn rel_walks_up_and_down() {
        let table: &[(&str, &str, Option<&str>)] = &[
            ("/a/b", "/a/b/c/d", Some("c/d")),
            ("/a/b", "/a/b", Some(".")),
            ("/a/b", "/a", Some("..")),
            ("/a/b", "/x/y", Some("../../x/y")),
            ("/a/b", "/a/bb/x", Some("../bb/x")),
            ("/a/b", "rel/x", None),
        ];
        for (base_path, target, expected) in table {
            let got = rel(base_path, target).ok().map(|r| want(&r));
            assert_eq!(
                got.as_deref(),
                expected.map(want).as_deref(),
                "Rel({base_path:?}, {target:?})"
            );
        }
    }

    #[test]
    fn cleaning_collapses_a_detour_back_to_the_same_directory() {
        let detour = join(&[want("/home/me/.aws").as_str(), "sub", "..", "credentials"]);
        assert_eq!(clean(&detour), want("/home/me/.aws/credentials"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_volumes_survive_cleaning() {
        assert_eq!(
            clean(r"C:\Users\me\.ssh\..\ssh\config"),
            r"C:\Users\me\ssh\config"
        );
        assert_eq!(clean(r"C:\a\..\.."), r"C:\");
        // A leading double separator is a volume here, not a redundant slash.
        assert_eq!(clean(r"//a//b//"), r"\\a\\b");
        assert_eq!(volume_name_len(r"//a//b"), 4);
        assert_eq!(clean(r"\\host\share\a\..\b"), r"\\host\share\b");
        assert_eq!(dir(r"C:\Users\me\.aws\credentials"), r"C:\Users\me\.aws");
        assert_eq!(base(r"C:\Users\me\.ssh\id_rsa"), "id_rsa");
        assert_eq!(base(r"C:"), r"\");
        assert_eq!(dir(r"C:"), r"C:.");
        assert_eq!(volume_name_len(r"\\host\share\x"), 12);
        assert_eq!(volume_name_len(r"C:\x"), 2);
        assert_eq!(volume_name_len(r"\\host\..\x"), 0);
        assert!(is_abs(r"C:\x"));
        assert!(is_abs(r"\\host\share\x"));
        assert!(!is_abs(r"C:x"));
        assert!(!is_abs(r"host\share"));
    }

    #[cfg(unix)]
    #[test]
    fn posix_names_carry_no_volume() {
        assert_eq!(volume_name_len("C:\\x"), 0);
        assert_eq!(clean("//a//b"), "/a/b");
        assert_eq!(clean("//a//b//"), "/a/b");
        assert!(is_abs("/a"));
        assert!(!is_abs("a"));
    }

    #[test]
    fn element_predicates_read_the_component_boundary() {
        let empty: &[(&str, usize, bool)] = &[
            ("/", 0, true),
            ("/.", 1, true),
            ("/.x", 1, false),
            ("a/", 1, true),
            ("a/.", 2, true),
            ("a/.b", 2, false),
            ("./", 0, true),
            ("..", 0, false),
            ("../.", 3, true),
            ("x", 0, false),
            ("", 0, false),
            ("", 4, false),
        ];
        for (path, at, expected) in empty {
            assert_eq!(
                is_empty_element(path.as_bytes(), *at),
                *expected,
                "empty element at {path:?}[{at}]"
            );
        }

        let parent: &[(&str, usize, bool)] = &[
            ("..", 0, true),
            ("../", 0, true),
            ("a/../", 2, true),
            ("a/..b", 2, false),
            ("...", 0, false),
            (".", 0, false),
            ("x", 0, false),
            ("", 0, false),
            ("", 4, false),
        ];
        for (path, at, expected) in parent {
            assert_eq!(
                is_parent_element(path.as_bytes(), *at),
                *expected,
                "parent element at {path:?}[{at}]"
            );
        }

        assert!(needs_separator(true, 0));
        assert!(!needs_separator(true, 1));
        assert!(needs_separator(true, 2));
        assert!(!needs_separator(false, 0));
        assert!(needs_separator(false, 1));
    }
}
