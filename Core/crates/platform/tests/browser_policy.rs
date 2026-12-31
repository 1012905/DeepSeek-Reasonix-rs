//! The navigation bound, arm by arm: the same table the Go oracle answers
//! (`internal/platform/browser/{policy,localpath}.go`), driven through the `PathHost` seam so a
//! row reads the same on either operating system. Nothing here starts a browser, opens a
//! socket, or reads the machine's own roots.
//!
//! Three rows are deliberately not the oracle's answer — `scope:link-dangling`,
//! `fail:root-unresolvable`, `fail:both-unresolvable`: where a link cannot be read, Go judges the
//! unresolved spelling and this port refuses, because an incomplete observation establishes no
//! scope.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use reasonix_platform::browser::fail::BrowserError;
use reasonix_platform::browser::policy::{
    FileVerdict, PathHost, System, check_current_url, check_url, judge_file, origin_of,
    serves_workspace,
};

/// A filesystem the rows decide: whose path rules apply, which links exist, which paths answer
/// to a read. A link mapped to `""` is one that cannot be read.
struct Fixture {
    windows: bool,
    roots: &'static [&'static str],
    links: &'static [(&'static str, &'static str)],
    present: &'static [&'static str],
}

struct Fake {
    windows: bool,
    links: HashMap<&'static str, &'static str>,
    present: HashSet<&'static str>,
    lookups: Cell<usize>,
}

impl Fake {
    fn mount(f: &'static Fixture) -> Fake {
        Fake {
            windows: f.windows,
            links: f.links.iter().copied().collect(),
            present: f.present.iter().copied().collect(),
            lookups: Cell::new(0),
        }
    }

    fn roots(f: &'static Fixture) -> Vec<String> {
        f.roots.iter().map(|r| (*r).to_owned()).collect()
    }
}

impl PathHost for Fake {
    fn windows_paths(&self) -> bool {
        self.windows
    }

    fn resolve_links(&self, path: &str) -> Option<String> {
        self.lookups.set(self.lookups.get() + 1);
        if let Some(target) = self.links.get(path) {
            return (!target.is_empty()).then(|| (*target).to_owned());
        }
        self.present.contains(path).then(|| path.to_owned())
    }
}

/// What one address gets: the admitted spelling, the origin a site grant names, and whether the
/// page is this workspace's own.
type Reading = (&'static str, &'static str, &'static str, bool);

fn outcomes(f: &'static Fixture, rows: &[Reading]) {
    let roots = Fake::roots(f);
    for (raw, want, want_origin, want_serves) in rows {
        let host = Fake::mount(f);
        let got = match check_url(raw, &roots, &host) {
            Ok(address) => format!("ok:{address}"),
            Err(BrowserError::NetworkPath { .. }) => "err:browser.network_path".to_owned(),
            Err(BrowserError::UrlRefused { .. }) => "err:browser.url_refused".to_owned(),
            Err(other) => panic!("the URL guard answered {other:?} for {raw:?}"),
        };
        assert_eq!(got, *want, "check_url({raw:?})");
        assert_eq!(origin_of(raw), *want_origin, "origin_of({raw:?})");
        let host = Fake::mount(f);
        assert_eq!(
            serves_workspace(raw, &roots, &host),
            *want_serves,
            "serves_workspace({raw:?})"
        );
    }
}

/// What one answer costs a caller: the dotted code a refusal carries, or `ok`. A launch code
/// from the navigation guard is a bug in it, not a row to pin.
fn answer<T>(got: Result<T, BrowserError>) -> &'static str {
    match got {
        Ok(_) => "ok",
        Err(BrowserError::NetworkPath { .. }) => "err:browser.network_path",
        Err(BrowserError::UrlRefused { .. }) => "err:browser.url_refused",
        Err(other) => panic!("the navigation guard answered {other:?}"),
    }
}

/// The links and files most rows are judged against: the fixtures differ in which root an
/// address is contained by, not in what the filesystem holds.
const SHARED_LINKS: [(&str, &str); 4] = [
    ("C:\\out\\link", "C:\\ws\\real"),
    ("C:\\ws\\dangling", ""),
    ("C:\\ws\\link", "C:\\secret\\x"),
    ("C:\\ws\\to-unc", "\\\\srv\\share\\x"),
];

const SHARED_FILES: [&str; 15] = [
    "C:\\other",
    "C:\\other\\a.txt",
    "C:\\secret",
    "C:\\secret\\x",
    "C:\\ws",
    "C:\\ws\\a",
    "C:\\ws\\a.",
    "C:\\ws\\a.txt",
    "C:\\ws\\a\\b\\c",
    "C:\\ws\\ab.txt",
    "C:\\ws\\real",
    "C:\\ws\\sub\\a.txt",
    "C:\\ws\\é中.txt",
    "C:\\wsevil",
    "C:\\wsevil\\a.txt",
];

/// The root most rows are judged against, and the filesystem behind it: `C:\ws\link` leaves it, `C:\out\link` enters it from outside, `to-unc` names another machine, `dangling` cannot be read.
const WS: Fixture = Fixture {
    windows: true,
    roots: &["C:\\ws"],
    links: &SHARED_LINKS,
    present: &SHARED_FILES,
};

/// A root on another machine, so containment would admit every share path if containment were what answered.
const UNC_ROOT: Fixture = Fixture {
    windows: true,
    roots: &["\\\\srv\\share"],
    links: &SHARED_LINKS,
    present: &SHARED_FILES,
};

/// No workspace root at all.
const NO_ROOTS: Fixture = Fixture {
    windows: true,
    roots: &[],
    links: &SHARED_LINKS,
    present: &SHARED_FILES,
};

/// Two roots, with the admitted path under the second one.
const TWO_ROOTS: Fixture = Fixture {
    windows: true,
    roots: &["C:\\other", "C:\\ws"],
    links: &SHARED_LINKS,
    present: &SHARED_FILES,
};

/// The root spelled in the other case, with a file whose name differs in case only.
const FOLDED: Fixture = Fixture {
    windows: true,
    roots: &["c:\\ws"],
    links: &SHARED_LINKS,
    present: &["C:\\WS\\A.TXT", "c:\\ws"],
};

/// A folded root naming the directory itself.
const FOLDED_EXACT: Fixture = Fixture {
    windows: true,
    roots: &["c:\\ws"],
    links: &SHARED_LINKS,
    present: &["C:\\WS", "c:\\ws"],
};

/// A folded root reached through a literal `..` that folds back onto it.
const DOTDOT_FOLDED: Fixture = Fixture {
    windows: true,
    roots: &["c:\\ws"],
    links: &SHARED_LINKS,
    present: &["C:\\WS\\..\\Ws\\a", "c:\\ws"],
};

/// The file resolves; the root is a link that cannot be followed.
const PATH_UNREAD: Fixture = Fixture {
    windows: true,
    roots: &["C:\\ws"],
    links: &[("C:\\ws", "")],
    present: &["C:\\ws\\a.txt"],
};

/// Neither side resolves.
const ROOT_UNREAD: Fixture = Fixture {
    windows: true,
    roots: &["C:\\ws"],
    links: &[("C:\\ws", ""), ("C:\\ws\\a.txt", "")],
    present: &[],
};

/// Every scheme the oracle's switch does not name is refused. The scheme is folded before the switch — `url.getScheme` lowercases — so `FILE:` is the `file` arm while `CHROME:` and `JAVASCRIPT:` stay unknown.
#[test]
fn scheme_arms_are_the_allow_list() {
    outcomes(
        &WS,
        &[
            ("about:blank", "ok:about:blank", "", false),
            ("about:blank?x", "ok:about:blank", "", false),
            ("ABOUT:blank", "ok:about:blank", "", false),
            ("about:config", "err:browser.url_refused", "", false),
            ("about:", "err:browser.url_refused", "", false),
            ("chrome://settings", "err:browser.url_refused", "", false),
            ("CHROME://settings", "err:browser.url_refused", "", false),
            ("javascript:alert(1)", "err:browser.url_refused", "", false),
            ("JavaScript:alert(1)", "err:browser.url_refused", "", false),
            (
                "data:text/html,<script>alert(1)</script>",
                "err:browser.url_refused",
                "",
                false,
            ),
            ("view-source:http://x", "err:browser.url_refused", "", false),
            ("file+system:x", "err:browser.url_refused", "", false),
            ("blob:http://x/y", "err:browser.url_refused", "", false),
            ("ws://x/y", "err:browser.url_refused", "", false),
            ("FILE+SYSTEM:x", "err:browser.url_refused", "", false),
            ("plain text", "err:browser.url_refused", "", false),
            ("://x", "err:browser.url_refused", "", false),
            ("", "err:browser.url_refused", "", false),
            ("   ", "err:browser.url_refused", "", false),
        ],
    );
}

/// `http` and `https` go wherever the network does; that breadth is this bound's documented posture, and `serves_workspace` — the loopback predicate a site grant is checked against — answers false for every non-loopback row.
#[test]
fn http_and_https_reach_any_host() {
    outcomes(
        &WS,
        &[
            (
                "http://example.com/x",
                "ok:http://example.com/x",
                "http://example.com",
                false,
            ),
            (
                "HTTPS://Example.COM/P",
                "ok:https://Example.COM/P",
                "https://example.com",
                false,
            ),
            (
                "https://user:pass@host.example/p",
                "ok:https://user:pass@host.example/p",
                "https://host.example",
                false,
            ),
            ("http://a@b/", "ok:http://a@b/", "http://b", false),
            ("http://x:", "ok:http://x:", "http://x:", false),
            (
                "http://xn--eek.co.uk/",
                "ok:http://xn--eek.co.uk/",
                "http://xn--eek.co.uk",
                false,
            ),
            ("http://[::1]", "ok:http://[::1]", "http://[::1]", true),
            (
                "http://[::1]:3000/app",
                "ok:http://[::1]:3000/app",
                "http://[::1]:3000",
                true,
            ),
            (
                "http://[fe80::1%25eth0]/",
                "ok:http://[fe80::1%25eth0]/",
                "http://[fe80::1%eth0]",
                false,
            ),
            (
                "http://éx.com/",
                "ok:http://%C3%A9x.com/",
                "http://éx.com",
                false,
            ),
            ("  http://ok/  ", "ok:http://ok/", "http://ok", false),
            ("http://ok/a b", "ok:http://ok/a%20b", "http://ok", false),
            ("http://ok/a%20b", "ok:http://ok/a%20b", "http://ok", false),
            (
                "http://ok/#\u{7f}evil",
                "ok:http://ok/#%7Fevil",
                "http://ok",
                false,
            ),
            (
                "http://127.0.0.1:3000/",
                "ok:http://127.0.0.1:3000/",
                "http://127.0.0.1:3000",
                true,
            ),
            (
                "http://LOCALHOST:3000/",
                "ok:http://LOCALHOST:3000/",
                "http://localhost:3000",
                true,
            ),
        ],
    );
}

/// An authority that cannot be placed names no page. A percent a host cannot carry — an escape for `B`, for `@`, for a colon — is refused rather than normalised, so an address cannot be spelled past the origin a grant is keyed on.
#[test]
fn http_hosts_the_parser_rejects_are_refused() {
    outcomes(
        &WS,
        &[
            ("http://", "err:browser.url_refused", "", false),
            ("http:///nohost", "err:browser.url_refused", "", false),
            ("http://a{b/", "err:browser.url_refused", "", false),
            ("http://a}/", "err:browser.url_refused", "", false),
            ("http://a\\b/", "err:browser.url_refused", "", false),
            ("http://a\\/x", "err:browser.url_refused", "", false),
            ("http://x%20y/", "err:browser.url_refused", "", false),
            ("http://foo:12:34/", "err:browser.url_refused", "", false),
            ("http://a%3Ab/", "err:browser.url_refused", "", false),
            ("http://[::1]x/", "err:browser.url_refused", "", false),
            ("http://ok/%zz", "err:browser.url_refused", "", false),
            ("htt\tp://evil.com/", "err:browser.url_refused", "", false),
            ("ht\ntp://ok/", "err:browser.url_refused", "", false),
            ("http://a%42b/", "err:browser.url_refused", "", false),
            ("http://a%40b/", "err:browser.url_refused", "", false),
            ("http://a%25b/", "ok:http://a%25b/", "http://a%b", false),
            ("http://a%80b/", "ok:http://a%80b/", "http://a�b", false),
            (
                "http://a%2580b/",
                "ok:http://a%2580b/",
                "http://a%80b",
                false,
            ),
            ("https://ok/%zz", "err:browser.url_refused", "", false),
        ],
    );
}

/// The `file:` arms, including the spellings a browser and a URL parser disagree about: `file://C:/x` names a drive, the leading-slash `/C:/x` form names one too, a bare `C:` is drive-relative and names no file, and a device prefix that is neither a drive nor a share is not a local path.
#[test]
fn file_readings_and_drive_letters() {
    outcomes(
        &WS,
        &[
            ("C:\\ws\\a.txt", "ok:file:///C:/ws/a.txt", "file://", true),
            ("C:/ws/a.txt", "ok:file:///C:/ws/a.txt", "file://", true),
            (
                "C:\\ws\\sub\\a.txt",
                "ok:file:///C:/ws/sub/a.txt",
                "file://",
                true,
            ),
            ("C:\\ws\\a\\b\\c", "ok:file:///C:/ws/a/b/c", "file://", true),
            (
                "file:///C:/ws/a.txt",
                "ok:file:///C:/ws/a.txt",
                "file://",
                true,
            ),
            (
                "FILE:///C:/ws/a.txt",
                "ok:file:///C:/ws/a.txt",
                "file://",
                true,
            ),
            ("C:\\ws", "ok:file:///C:/ws", "file://", true),
            ("file:///C:/ws/a.", "ok:file:///C:/ws/a.", "file://", true),
            (
                "file:///C:/ws/a\tb.txt",
                "ok:file:///C:/ws/ab.txt",
                "file://",
                true,
            ),
            (
                "file:///C:/ws/%C3%A9%E4%B8%AD.txt",
                "ok:file:///C:/ws/%C3%A9%E4%B8%AD.txt",
                "file://",
                true,
            ),
            (
                "file:///C:/ws/é中.txt",
                "ok:file:///C:/ws/%C3%A9%E4%B8%AD.txt",
                "file://",
                true,
            ),
            (
                "file:///C:/ws/a.txt?q=1",
                "ok:file:///C:/ws/a.txt?q=1",
                "file://",
                true,
            ),
            (
                "file:///C:/ws/a.txt#h",
                "ok:file:///C:/ws/a.txt#h",
                "file://",
                true,
            ),
            (
                "file://localhost/C:/ws/a",
                "ok:file:///C:/ws/a",
                "file://",
                true,
            ),
            ("file://C:/ws/a", "ok:file:///C:/ws/a", "file://", true),
            (
                "file://C:/ws/a.txt",
                "ok:file:///C:/ws/a.txt",
                "file://",
                true,
            ),
            (
                "file://./C:/ws/a.txt",
                "err:browser.network_path",
                "",
                false,
            ),
            (
                "file://otherhost/C:/ws/a",
                "err:browser.network_path",
                "",
                false,
            ),
            ("/C:/ws/a.txt", "ok:file:///C:/ws/a.txt", "file://", true),
            (
                "\\\\?\\C:\\ws\\a.txt",
                "ok:file:///C:/ws/a.txt",
                "file://",
                true,
            ),
            (
                "\\\\.\\C:\\ws\\a.txt",
                "ok:file:///C:/ws/a.txt",
                "file://",
                true,
            ),
            ("\\\\.\\C:\\ws", "ok:file:///C:/ws", "file://", true),
            ("\\\\?\\Global??\\x", "err:browser.network_path", "", false),
            ("\\\\??\\C:\\ws\\a", "err:browser.network_path", "", false),
            (
                "\\\\??\\UNC\\srv\\share\\a",
                "err:browser.network_path",
                "",
                false,
            ),
            (
                "\\\\?\\UNC\\srv\\share\\a",
                "err:browser.network_path",
                "",
                false,
            ),
            (
                "\\\\?\\unc\\srv\\share\\a",
                "err:browser.network_path",
                "",
                false,
            ),
            ("C:", "err:browser.url_refused", "", false),
            ("C:foo", "err:browser.url_refused", "", false),
            ("file:", "err:browser.url_refused", "file://", false),
            ("file://", "err:browser.url_refused", "file://", false),
            ("file:///", "err:browser.url_refused", "file://", false),
            ("/ws/a.txt", "err:browser.url_refused", "file://", false),
            (
                "file:C:/ws/a.txt",
                "err:browser.url_refused",
                "file://",
                false,
            ),
            ("file:///C:/ws/%zz", "err:browser.url_refused", "", false),
            (
                "file:///C:/ws/a.txt#\u{7f}evil",
                "err:browser.url_refused",
                "",
                false,
            ),
            ("file:///C%3A/ws/a", "ok:file:///C%3A/ws/a", "file://", true),
            (
                "file:///C%253A/ws/a",
                "ok:file:///C%253A/ws/a",
                "file://",
                true,
            ),
            (
                "file:///C%5cws/x",
                "err:browser.url_refused",
                "file://",
                false,
            ),
        ],
    );
}

/// Containment is decided after the links resolve: a link inside a root that leaves it is refused, a link outside that lands inside is admitted, a share target is refused on its spelling, and a link that cannot be read is refused.
#[test]
fn containment_is_judged_on_resolved_links() {
    outcomes(
        &WS,
        &[
            (
                "C:\\other\\a.txt",
                "err:browser.url_refused",
                "file://",
                false,
            ),
            (
                "C:\\wsevil\\a.txt",
                "err:browser.url_refused",
                "file://",
                false,
            ),
            (
                "C:\\ws\\..\\wsevil\\a",
                "err:browser.url_refused",
                "file://",
                false,
            ),
            (
                "file:///C:/ws/%2e%2e/Windows/a",
                "err:browser.url_refused",
                "file://",
                false,
            ),
            (
                "file:///C:/ws/%252e%252e/x",
                "err:browser.url_refused",
                "file://",
                false,
            ),
            (
                "file:///C:/ws\\..\\Windows\\a",
                "err:browser.url_refused",
                "file://",
                false,
            ),
            ("C:\\ws\\link", "err:browser.url_refused", "file://", false),
            ("C:\\out\\link", "ok:file:///C:/out/link", "file://", true),
            (
                "C:\\ws\\to-unc",
                "err:browser.url_refused",
                "file://",
                false,
            ),
            (
                "C:\\ws\\dangling",
                "err:browser.url_refused",
                "file://",
                false,
            ), // the oracle judges the unresolved name
            ("\\\\srv\\share\\a", "err:browser.network_path", "", false),
            (
                "\\\\srv\\share\\sub\\a",
                "err:browser.network_path",
                "",
                false,
            ),
            ("file://srv/share/a", "err:browser.network_path", "", false),
        ],
    );
}

/// Which roots decide: none admits no file, a later root still matches, and Windows case folding is a rule about the prefix as well as the name — a root that ends where a sibling's name begins still does not contain it.
#[test]
fn root_set_and_case_folding() {
    outcomes(
        &NO_ROOTS,
        &[("C:\\ws\\a.txt", "err:browser.url_refused", "file://", false)],
    );
    outcomes(
        &TWO_ROOTS,
        &[("C:\\ws\\a.txt", "ok:file:///C:/ws/a.txt", "file://", true)],
    );
    outcomes(
        &FOLDED,
        &[("C:\\WS\\A.TXT", "ok:file:///C:/WS/A.TXT", "file://", true)],
    );
    outcomes(
        &FOLDED_EXACT,
        &[("C:\\WS", "ok:file:///C:/WS", "file://", true)],
    );
    outcomes(
        &DOTDOT_FOLDED,
        &[(
            "C:\\WS\\..\\Ws\\a",
            "ok:file:///C:/WS/../Ws/a",
            "file://",
            true,
        )],
    );
}

/// An unreadable path is not a location. The file, the root, or both resolve to nothing here,
/// and the guard refuses where the oracle keeps the unresolved spelling and calls it inside. An
/// unreadable root drops out of the scan, which is `Outside`; an unreadable path leaves the scope
/// unobserved, which is `Unresolved`. Both refuse; only `Inside` would open a page.
#[test]
fn an_unreadable_path_is_not_a_location() {
    let roots = Fake::roots(&PATH_UNREAD);
    let host = Fake::mount(&PATH_UNREAD);
    assert_eq!(
        answer(check_url("C:\\ws\\a.txt", &roots, &host)),
        "err:browser.url_refused",
        "fail:root-unresolvable"
    );
    assert_eq!(
        judge_file("C:\\ws\\a.txt", &roots, &host),
        FileVerdict::Outside,
        "fail:root-unresolvable verdict"
    );

    let roots = Fake::roots(&ROOT_UNREAD);
    let host = Fake::mount(&ROOT_UNREAD);
    assert_eq!(
        answer(check_url("C:\\ws\\a.txt", &roots, &host)),
        "err:browser.url_refused",
        "fail:both-unresolvable"
    );
    assert_eq!(
        judge_file("C:\\ws\\a.txt", &roots, &host),
        FileVerdict::Unresolved,
        "fail:both-unresolvable verdict"
    );
}

/// The negative control for the network arm: a share spelling is refused on its spelling
/// alone — under a root that would contain it, under the local root, and with no lookup at all,
/// because following a share is itself a connection to the machine that names it. One row is the
/// parser's refusal rather than the guard's, and it answers without a lookup too.
#[test]
fn unc_is_refused_before_any_lookup() {
    for (raw, want) in [
        ("\\\\srv\\share\\a", "err:browser.network_path"),
        ("\\\\srv\\share\\sub\\a", "err:browser.network_path"),
        ("\\\\SRV\\Share\\A", "err:browser.network_path"),
        ("\\\\srv\\share....\\a", "err:browser.network_path"),
        ("\\\\srv\\share\\..\\..\\..\\x", "err:browser.network_path"),
        ("\\\\srv@evil\\share\\a", "err:browser.network_path"),
        ("file://srv/share/a", "err:browser.network_path"),
        ("FILE://SRV/share/a", "err:browser.network_path"),
        ("file:////srv/share/a", "err:browser.network_path"),
        ("//srv/share/a", "err:browser.url_refused"),
    ] {
        for fixture in [&UNC_ROOT, &WS] {
            let roots = Fake::roots(fixture);
            let host = Fake::mount(fixture);
            assert_eq!(
                answer(check_url(raw, &roots, &host)),
                want,
                "check_url({raw:?}) under {roots:?}"
            );
            assert_eq!(host.lookups.get(), 0, "check_url({raw:?}) was looked up");
        }
    }
}

/// The same guard under POSIX path rules. The oracle cannot answer these rows from a Windows
/// host: its containment step calls `filepath.IsAbs` and `filepath.Rel`, which read the running
/// system rather than the seam. Each expectation is read off `policy.go` with `windowsPaths ==
/// false` — `spelledAsNetwork` (`:96`) is false everywhere, `FromSlash` is the identity, `IsAbs` a
/// `/` prefix — while the address an admitted row lands on is the oracle's own reading, verified
/// above, because `LocalPathURL` consults no operating system. No row is cfg-gated: the seam
/// decides the rules, so a Linux runner executes these same bytes.
#[test]
fn posix_path_rules() {
    outcomes(
        &POSIX,
        &[
            ("/ws/a.txt", "ok:file:///ws/a.txt", "file://", true),
            ("file:///ws/a.txt", "ok:file:///ws/a.txt", "file://", true),
            ("/srv/share/a", "ok:file:///srv/share/a", "file://", true),
            ("\\\\srv\\share\\a", "err:browser.network_path", "", false),
            ("/WS/A.TXT", "err:browser.url_refused", "file://", false),
            ("/ws/link", "err:browser.url_refused", "file://", false),
            ("ws/a.txt", "err:browser.url_refused", "", false),
        ],
    );
    let roots = Fake::roots(&POSIX);
    let host = Fake::mount(&POSIX);
    assert_eq!(judge_file("/WS/A.TXT", &roots, &host), FileVerdict::Outside);
    // A backslash is part of a file's name under POSIX rules, not a separator elsewhere, and
    // a link is followed to what it really is before either root is consulted.
    assert_eq!(
        judge_file("/ws/a\\b.txt", &roots, &host),
        FileVerdict::Inside
    );
    assert_eq!(
        judge_file("/ws/../srv/share/a", &roots, &host),
        FileVerdict::Inside
    );
    // The network arm of `judgeFile` is a Windows rule: the same spelling is only a path
    // that happens to be relative here, and `check_url` still refuses it earlier.
    assert_eq!(
        judge_file("\\\\srv\\share\\a", &roots, &host),
        FileVerdict::Outside
    );
}

/// A POSIX root pair, whose only separator is `/`: a backslash is an ordinary byte in a file's name there.
const POSIX: Fixture = Fixture {
    windows: false,
    roots: &["/ws", "/srv/share"],
    links: &[
        ("/ws/../srv/share/a", "/srv/share/a"),
        ("/ws/link", "/other/x"),
    ],
    present: &[
        "/WS/A.TXT",
        "/other/x",
        "/srv",
        "/srv/share",
        "/srv/share/a",
        "/ws",
        "/ws/a.txt",
        "/ws/a\\b.txt",
    ],
};

/// The verdicts the guard distinguishes, as an enum rather than as text: a file that cannot be
/// read is not the same answer as a file that lies elsewhere, and a share is not a file.
#[test]
fn judge_file_verdicts() {
    let roots = Fake::roots(&WS);
    let host = Fake::mount(&WS);
    assert_eq!(
        judge_file("C:\\ws\\a.txt", &roots, &host),
        FileVerdict::Inside
    );
    assert_eq!(
        judge_file("C:\\other\\a.txt", &roots, &host),
        FileVerdict::Outside
    );
    assert_eq!(
        judge_file("C:\\ws\\dangling", &roots, &host),
        FileVerdict::Unresolved
    );
    assert_eq!(judge_file("", &roots, &host), FileVerdict::Outside);
    // A share below a share root is `Inside` to this verdict: the page is refused by the
    // address classifier in `check_url`, not here, which is the file tools' own rule.
    let host = Fake::mount(&UNC_ROOT);
    assert_eq!(
        judge_file("\\\\srv\\share\\a", &Fake::roots(&UNC_ROOT), &host),
        FileVerdict::Inside
    );
    // Against a local root the same spelling is the network verdict, still with no lookup.
    let host = Fake::mount(&WS);
    assert_eq!(
        judge_file("\\\\srv\\share\\a", &roots, &host),
        FileVerdict::Network
    );
    assert_eq!(host.lookups.get(), 0, "a share path was looked up");
}

/// The second bound, on the page a tab already sits on, which a link from an admitted local file
/// can still leave. The exemptions are the empty page and the browser's own error page: what a
/// refused load leaves behind has to stay readable. Everything else is the same rule.
#[test]
fn the_landing_bound_exempts_only_the_error_pages() {
    let roots = Fake::roots(&WS);
    for exempt in [
        "",
        "about:blank",
        "about:blank?x",
        "chrome-error://chromewebdata/",
    ] {
        assert_eq!(
            check_current_url(exempt, &roots, &Fake::mount(&WS)),
            Ok(()),
            "exempt: {exempt:?}"
        );
    }
    // The exemption is a prefix, so a page the first bound refuses stays readable on a tab: only
    // a navigation is gated here, not the reading of what the browser already shows.
    assert_eq!(
        check_current_url("about:config", &roots, &Fake::mount(&WS)),
        Ok(())
    );
    assert_eq!(
        answer(check_url("about:config", &roots, &Fake::mount(&WS))),
        "err:browser.url_refused"
    );
    for (refused, want) in [
        ("chrome://settings", "err:browser.url_refused"),
        ("javascript:alert(1)", "err:browser.url_refused"),
        ("file:///C:/other/a.txt", "err:browser.url_refused"),
        ("\\\\srv\\share\\a", "err:browser.network_path"),
    ] {
        assert_eq!(
            answer(check_current_url(refused, &roots, &Fake::mount(&WS))),
            want,
            "check_current_url({refused:?})"
        );
    }
    for admitted in ["file:///C:/ws/a.txt", "http://example.com/x"] {
        assert_eq!(
            answer(check_current_url(admitted, &roots, &Fake::mount(&WS))),
            "ok",
            "check_current_url({admitted:?})"
        );
    }
    for raw in [
        "http://example.com/x",
        "file:///C:/ws/a.txt",
        "file:///C:/other/a.txt",
        "\\\\srv\\share\\a",
    ] {
        let host = Fake::mount(&WS);
        assert_eq!(
            answer(check_current_url(raw, &roots, &host)),
            answer(check_url(raw, &roots, &host)),
            "{raw:?} is the same rule on both bounds"
        );
    }
}

/// The seam the frontends hand the guard. These rows are the ones every operating system answers
/// the same way, and they are what makes `Unresolved` a reachable verdict rather than one a test
/// constructs: a path that is not there resolves to nothing, and a parent is not its child.
#[test]
fn the_system_host_resolves_what_exists_and_nothing_that_does_not() {
    let dir = env!("CARGO_MANIFEST_DIR").to_owned();
    let roots = vec![dir.clone()];
    let inside = Path::new(&dir).join("Cargo.toml");
    let inside = inside.to_string_lossy().into_owned();
    assert_eq!(judge_file(&inside, &roots, &System), FileVerdict::Inside);
    assert!(check_url(&inside, &roots, &System).is_ok());
    let gone = Path::new(&dir).join("no-such-file-5c9d1.txt");
    assert_eq!(
        judge_file(&gone.to_string_lossy(), &roots, &System),
        FileVerdict::Unresolved
    );
    let parent = Path::new(&dir)
        .parent()
        .expect("the crate lives under a directory");
    assert_eq!(
        judge_file(&parent.to_string_lossy(), &roots, &System),
        FileVerdict::Outside
    );
    assert_eq!(System.windows_paths(), cfg!(windows));
}
