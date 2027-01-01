//! Handing one document to this machine's default program, the way a double
//! click would (Go `internal/platform/opendoc`, plus the confinement and typing
//! Go's `frontend/serve/open_document.go` ran before it called that package).
//!
//! The route that mounts this keeps only its grant gate and the code each arm
//! answers with; which file may be opened at all is the kernel's answer, so both
//! frontends inherit one judgement. Every refusal is its own variant: an absent
//! file, a directory, a type nobody lists, and a path that leaves the roots
//! through a link are four different things for a caller to say.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// The types the system opener may be handed: each is a document its default
/// program renders, never something that runs as a program.
pub const OPENABLE_EXTENSIONS: [&str; 16] = [
    ".html",
    ".htm",
    ".xhtml",
    ".svg",
    ".pdf",
    ".doc",
    ".docx",
    ".xls",
    ".xlsx",
    ".ppt",
    ".pptx",
    ".md",
    ".markdown",
    ".txt",
    ".csv",
    ".tsv",
];

/// The Windows opener's fixed first argument; the file never shares a token with
/// a command (`rundll32` is a program, not a shell).
pub const WINDOWS_PROTOCOL_HANDLER: &str = "url.dll,FileProtocolHandler";

/// Why no document reached the machine.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OpenError {
    /// Nothing usable was named: blank, or a spelling that reads as an option or
    /// a URL rather than a path (Go `ErrNotAbsolute`).
    #[error("opendoc: the path must be absolute")]
    NotAbsolute,
    /// The named path is not inside the workspace or a granted folder.
    #[error("the file is outside the workspace and its granted folders")]
    OutsideRoots,
    /// The name lies inside the roots but the file it reaches does not.
    #[error("the file resolves outside the workspace and its granted folders")]
    ResolvesOutside,
    /// No file is there, or the one that was resolves to nothing.
    #[error("the file does not exist")]
    NotFound,
    /// Something is there and it is not a file.
    #[error("only a file can be opened")]
    NotFile,
    /// A regular file of a type nobody listed.
    #[error("this type of file is not opened from here ({extension:?})")]
    DisallowedType { extension: String },
    /// The opener never started.
    #[error("the document could not be opened ({kind:?})")]
    Launch { kind: ErrorKind },
}

/// Why a URL never reached the machine's browser.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UrlOpenError {
    /// The scheme opener programs hand to the OS protocol handler; anything
    /// else (a `file://` or a custom scheme) is not a web page this flow opens.
    #[error("only an http or https URL is opened ({spelled:?})")]
    NotWeb { spelled: String },
    /// The opener never started.
    #[error("the page could not be opened ({kind:?})")]
    Launch { kind: ErrorKind },
}

/// The program each OS asks to open a file. Windows goes through `rundll32`'s
/// protocol handler precisely so no `cmd` sits in front of the path.
pub fn opener_program(os: &str) -> &'static str {
    match os {
        "macos" => "open",
        "windows" => "rundll32",
        _ => "xdg-open",
    }
}

/// The whole argument vector: the handler token where the OS needs one, then the
/// file as one positional element.
pub fn opener_argv(os: &str, path: &str) -> Vec<String> {
    let mut argv = Vec::new();
    if os == "windows" {
        argv.push(WINDOWS_PROTOCOL_HANDLER.to_owned());
    }
    argv.push(path.to_owned());
    argv
}

/// Whether a type may be handed to the opener, judged on the lowered extension.
pub fn is_openable(extension: &str) -> bool {
    OPENABLE_EXTENSIONS.contains(&extension)
}

/// Asks the platform to open one document, confined to `workspace` plus
/// `extra_roots`. Answers the resolved path the opener was handed.
pub fn open(path: &str, workspace: &str, extra_roots: &[String]) -> Result<String, OpenError> {
    open_with(
        &SystemOpener,
        std::env::consts::OS,
        path,
        workspace,
        extra_roots,
    )
}

/// [`open`] over an injected opener, so the transport contract is testable
/// without launching anything — the seam Go declares as `var launchDocument`.
pub fn open_with(
    launcher: &dyn DocumentLauncher,
    os: &str,
    path: &str,
    workspace: &str,
    extra_roots: &[String],
) -> Result<String, OpenError> {
    let named = path.trim();
    if named.is_empty() || named.contains("://") {
        return Err(OpenError::NotAbsolute);
    }
    let candidate = if Path::new(named).is_absolute() || workspace.trim().is_empty() {
        PathBuf::from(named)
    } else {
        Path::new(workspace.trim()).join(named)
    };
    // The last guard against a value that could be read as an option or a URL:
    // with nothing to join onto, a relative name never reaches an opener.
    if !candidate.is_absolute() {
        return Err(OpenError::NotAbsolute);
    }

    let roots = roots(workspace, extra_roots);
    if !admits_lexically(&roots, &candidate) {
        return Err(OpenError::OutsideRoots);
    }
    // Judge after following links: the type and the place that count are the real
    // file's, so a link out of the roots cannot make the lexical answer lie.
    let resolved = match std::fs::canonicalize(&candidate) {
        Ok(real) => crate::git::strip_verbatim(&real),
        Err(_) if candidate.symlink_metadata().is_ok() => return Err(OpenError::ResolvesOutside),
        Err(_) => return Err(OpenError::NotFound),
    };
    if !within_resolved_roots(&roots, &resolved) {
        return Err(OpenError::ResolvesOutside);
    }
    let info = std::fs::metadata(&resolved).map_err(|_| OpenError::NotFound)?;
    if !info.is_file() {
        return Err(OpenError::NotFile);
    }
    let extension = file_extension(&resolved);
    if !is_openable(&extension) {
        return Err(OpenError::DisallowedType { extension });
    }
    let resolved = resolved.to_string_lossy().into_owned();
    launcher.start(opener_program(os), &opener_argv(os, &resolved))?;
    Ok(resolved)
}

/// Asks the machine's browser to open one web URL (Go `openAuthorizationPage`):
/// `open` on macOS, the rundll32 protocol handler on Windows, `xdg-open`
/// elsewhere. The launcher starts and is not waited on.
pub fn open_url(url: &str) -> Result<(), UrlOpenError> {
    open_url_with(&SystemOpener, std::env::consts::OS, url)
}

/// [`open_url`] over an injected launcher, so the scheme judgement is testable
/// without launching anything.
pub fn open_url_with(
    launcher: &dyn DocumentLauncher,
    os: &str,
    url: &str,
) -> Result<(), UrlOpenError> {
    let named = url.trim();
    let lowered = named.to_ascii_lowercase();
    if !lowered.starts_with("http://") && !lowered.starts_with("https://") {
        return Err(UrlOpenError::NotWeb {
            spelled: named.to_owned(),
        });
    }
    launcher
        .start(opener_program(os), &opener_argv(os, named))
        .map_err(|err| match err {
            OpenError::Launch { kind } => UrlOpenError::Launch { kind },
            // A URL runs no containment or type judgement; only the launch fails.
            OpenError::NotAbsolute
            | OpenError::OutsideRoots
            | OpenError::ResolvesOutside
            | OpenError::NotFound
            | OpenError::NotFile
            | OpenError::DisallowedType { .. } => UrlOpenError::Launch {
                kind: ErrorKind::Unsupported,
            },
        })
}

/// The roots a document may lie in: the workspace first, then what was granted.
fn roots(workspace: &str, extra_roots: &[String]) -> Vec<PathBuf> {
    let workspace = workspace.trim();
    let mut out = Vec::with_capacity(1 + extra_roots.len());
    if !workspace.is_empty() {
        out.push(PathBuf::from(workspace));
    }
    out.extend(extra_roots.iter().map(|root| PathBuf::from(root.trim())));
    out
}

/// Whether one root admits `candidate` as written or as its own links resolve, so
/// a path spelled either way passes (Go `lexicallyWithin`).
fn admits_lexically(roots: &[PathBuf], candidate: &Path) -> bool {
    let candidate = crate::path_clean::clean_lexical(candidate);
    roots.iter().any(|root| {
        let as_written = crate::path_clean::clean_lexical(root);
        if reasonix_core::pathguard::lexical_within(&as_written, &candidate) {
            return true;
        }
        crate::git::real_path(&root.to_string_lossy())
            .is_some_and(|real| reasonix_core::pathguard::lexical_within(&real, &candidate))
    })
}

/// Judges the resolved file against each root's own resolved form (Go
/// `withinAny`); a root that resolves to nothing admits nothing.
fn within_resolved_roots(roots: &[PathBuf], resolved: &Path) -> bool {
    roots.iter().any(|root| {
        crate::git::real_path(&root.to_string_lossy())
            .is_some_and(|real| reasonix_core::pathguard::lexical_within(&real, resolved))
    })
}

/// Go `filepath.Ext`, which counts a leading dot as the extension where
/// `Path::extension` reports no extension at all.
fn file_extension(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    match name.rfind('.') {
        Some(index) => name[index..].to_ascii_lowercase(),
        None => String::new(),
    }
}

/// Starts the platform's opener without waiting for it, so a request is not held
/// for the length of a reading session (Go's `var start`, opendoc.go:15).
pub trait DocumentLauncher {
    /// Runs `program` with `argv`, returning once it has started.
    fn start(&self, program: &str, argv: &[String]) -> Result<(), OpenError>;
}

/// The production arm: one `Command::new`, argv exactly as built, no shell in front.
struct SystemOpener;

impl DocumentLauncher for SystemOpener {
    fn start(&self, program: &str, argv: &[String]) -> Result<(), OpenError> {
        let mut command = std::process::Command::new(program);
        command.args(argv);
        let mut child = command
            .spawn()
            .map_err(|err| OpenError::Launch { kind: err.kind() })?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Six of the paths Go hands its own argument test, minus the one it builds
    /// by repetition (opendoc_windows_test.go:16-24).
    const AWKWARD_PATHS: [&str; 6] = [
        r"C:\Users\me\my site\index.html",
        r"C:\work\a & b\x.html",
        r"C:\work\100%\%PATH%.html",
        r"C:\work\a^b\c^^d.html",
        r"C:\work\中文 目录\页面 é ü.html",
        r#"C:\work\say "hi" (1).html"#,
    ];

    /// An opener that records what it was handed and answers from a fixed arm.
    struct Scripted {
        calls: Mutex<Vec<(String, Vec<String>)>>,
        answer: Result<(), OpenError>,
    }

    impl Scripted {
        fn accepting() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                answer: Ok(()),
            }
        }

        fn ending(err: OpenError) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                answer: Err(err),
            }
        }

        fn calls(&self) -> Vec<(String, Vec<String>)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl DocumentLauncher for Scripted {
        fn start(&self, program: &str, argv: &[String]) -> Result<(), OpenError> {
            self.calls
                .lock()
                .unwrap()
                .push((program.to_owned(), argv.to_vec()));
            self.answer.clone()
        }
    }

    /// A scratch dir in its canonical spelling, so a resolved answer can be
    /// compared byte for byte with the path the test wrote.
    fn scratch() -> (tempfile::TempDir, PathBuf) {
        let dir = crate::test_support::tempdir();
        let real = std::fs::canonicalize(dir.path()).expect("canonical scratch");
        (dir, crate::git::strip_verbatim(&real))
    }

    /// A file at `rel` under `dir`, answering its path.
    fn place(dir: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(&path, bytes).expect("write");
        path
    }

    /// One aliased spelling of `target`: a symlink on unix, a junction on Windows
    /// (privilege-free, where a directory symlink needs one). `None` when the
    /// filesystem cannot make one — the shape `git/tests.rs` already uses.
    #[cfg(unix)]
    fn aliased(holder: &Path, target: &Path) -> Option<PathBuf> {
        let link = holder.join("alias");
        std::os::unix::fs::symlink(target, &link).ok()?;
        Some(link)
    }

    #[cfg(windows)]
    fn aliased(holder: &Path, target: &Path) -> Option<PathBuf> {
        let link = holder.join("alias");
        let out = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(target)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        Some(link)
    }

    #[cfg(not(any(unix, windows)))]
    fn aliased(_holder: &Path, _target: &Path) -> Option<PathBuf> {
        None
    }

    #[test]
    fn each_os_is_asked_its_own_default_program_and_never_a_shell() {
        for (os, program) in [
            ("macos", "open"),
            ("windows", "rundll32"),
            ("linux", "xdg-open"),
            ("freebsd", "xdg-open"),
        ] {
            assert_eq!(opener_program(os), program, "os {os}");
            assert!(!program.contains(' '), "{program} is a program, not a line");
            assert!(
                !matches!(
                    program,
                    "cmd" | "cmd.exe" | "powershell" | "powershell.exe" | "sh"
                ),
                "no shell is ever started"
            );
        }
    }

    #[test]
    fn an_awkward_path_arrives_as_exactly_one_argument() {
        let long = format!(
            r"C:\work\trailing backslash\{}\deep\x.html",
            "very long segment name ".repeat(14)
        );
        for path in AWKWARD_PATHS.iter().chain(std::iter::once(&long.as_str())) {
            assert_eq!(
                opener_argv("windows", path),
                vec![WINDOWS_PROTOCOL_HANDLER.to_owned(), (*path).to_owned()],
                "path {path:?}"
            );
            assert_eq!(opener_argv("linux", path), vec![(*path).to_owned()]);
            assert_eq!(opener_argv("macos", path), vec![(*path).to_owned()]);
        }
    }

    #[test]
    fn a_hostile_caller_string_stays_one_argument_of_the_vector() {
        for payload in [
            r"C:\ws\a.html & calc",
            r"C:\ws\a.html|tee",
            "C:/ws/$(calc).html",
            "C:/ws/`;id`.html",
            "C:/ws/a\nb.html",
        ] {
            assert_eq!(
                opener_argv("linux", payload),
                vec![payload.to_owned()],
                "payload {payload:?}"
            );
            let argv = opener_argv("windows", payload);
            assert_eq!(argv.len(), 2, "argv {argv:?}");
            assert_eq!(argv[0], WINDOWS_PROTOCOL_HANDLER, "the token is fixed");
            assert_eq!(argv[1], payload, "the caller owns one element");
        }
    }

    #[test]
    fn the_openable_types_are_go_listed_extensions_verbatim() {
        assert_eq!(
            OPENABLE_EXTENSIONS,
            [
                ".html",
                ".htm",
                ".xhtml",
                ".svg",
                ".pdf",
                ".doc",
                ".docx",
                ".xls",
                ".xlsx",
                ".ppt",
                ".pptx",
                ".md",
                ".markdown",
                ".txt",
                ".csv",
                ".tsv",
            ]
        );
        assert!(is_openable(".html"));
        assert!(!is_openable(".exe"));
        assert!(!is_openable(".html\""));
        assert!(!is_openable(""));
    }

    #[test]
    fn a_listed_type_opens_and_an_unlisted_one_is_refused_by_its_own_variant() {
        let (_dir, base) = scratch();
        let root = base.join("ws");
        let listed = place(&root, "notes.md", b"# hi");
        let unlisted = place(&root, "build.exe", b"MZ");
        let launcher = Scripted::accepting();
        let workspace = root.to_string_lossy().into_owned();

        let answer = open_with(
            &launcher,
            "linux",
            &listed.to_string_lossy(),
            &workspace,
            &[],
        )
        .expect("a markdown file opens");
        assert_eq!(answer, listed.to_string_lossy().into_owned());

        let err = open_with(
            &launcher,
            "linux",
            &unlisted.to_string_lossy(),
            &workspace,
            &[],
        )
        .expect_err("an executable never opens");
        assert!(
            matches!(err, OpenError::DisallowedType { extension: ref ext } if ext == ".exe"),
            "{err:?}"
        );
        assert_eq!(
            launcher.calls().len(),
            1,
            "the refused type started nothing"
        );
    }

    #[test]
    fn the_extension_is_go_ext_so_a_leading_dot_counts() {
        assert_eq!(file_extension(Path::new("/ws/notes.MD")), ".md");
        assert_eq!(file_extension(Path::new("/ws/.env")), ".env");
        assert_eq!(file_extension(Path::new("/ws/archive.tar.gz")), ".gz");
        assert_eq!(file_extension(Path::new("/ws/noextension")), "");
    }

    #[test]
    fn a_directory_answers_not_file_and_a_missing_path_not_found() {
        let (_dir, base) = scratch();
        let root = base.join("ws");
        let docs = place(&root, "docs/a.html", b"x");
        let folder = docs.parent().expect("parent").to_path_buf();
        let launcher = Scripted::accepting();
        let workspace = root.to_string_lossy().into_owned();

        let err = open_with(
            &launcher,
            "linux",
            &folder.to_string_lossy(),
            &workspace,
            &[],
        )
        .expect_err("a folder is not a document");
        assert_eq!(err, OpenError::NotFile);

        let absent = root.join("gone.html");
        let err = open_with(
            &launcher,
            "linux",
            &absent.to_string_lossy(),
            &workspace,
            &[],
        )
        .expect_err("nothing is there");
        assert_eq!(err, OpenError::NotFound);
        assert!(launcher.calls().is_empty(), "both refusals started nothing");
    }

    #[test]
    fn a_relative_name_is_taken_against_the_workspace() {
        let (_dir, base) = scratch();
        let root = base.join("ws");
        let doc = place(&root, "index.html", b"<html>");
        let launcher = Scripted::accepting();
        let workspace = root.to_string_lossy().into_owned();
        let answer = open_with(&launcher, "linux", "index.html", &workspace, &[]).expect("joined");
        assert_eq!(answer, doc.to_string_lossy().into_owned());
        assert_eq!(launcher.calls()[0].1, vec![answer]);

        // With no workspace there is nothing to join onto, so the name itself is
        // refused rather than resolved against the process directory.
        let launcher = Scripted::accepting();
        let err = open_with(&launcher, "linux", "-flag", "", &[]).expect_err("relative");
        assert_eq!(err, OpenError::NotAbsolute);
        assert!(launcher.calls().is_empty());
    }

    #[test]
    fn a_blank_or_url_spelling_is_refused_before_anything_starts() {
        let (_dir, base) = scratch();
        let workspace = base.join("ws").to_string_lossy().into_owned();
        for named in ["", "   ", "https://example.com/", "file:///etc/passwd"] {
            let launcher = Scripted::accepting();
            let err = open_with(&launcher, "linux", named, &workspace, &[]).expect_err("no path");
            assert_eq!(err, OpenError::NotAbsolute, "name {named:?}");
            assert!(launcher.calls().is_empty(), "name {named:?}");
        }
    }

    #[test]
    fn a_sibling_prefix_is_not_inside_the_root() {
        let (_dir, base) = scratch();
        let root = base.join("ws");
        place(&root, "index.html", b"x");
        let sibling = place(&base.join("ws-evil"), "secret.html", b"x");
        let launcher = Scripted::accepting();
        let err = open_with(
            &launcher,
            "linux",
            &sibling.to_string_lossy(),
            &root.to_string_lossy(),
            &[],
        )
        .expect_err("ws-evil is not ws");
        assert_eq!(err, OpenError::OutsideRoots);
        assert!(launcher.calls().is_empty());
    }

    #[test]
    fn a_link_out_of_the_roots_is_refused_after_resolving() {
        let (_dir, base) = scratch();
        let root = base.join("ws");
        place(&root, "index.html", b"x");
        let outside = base.join("secret-outside");
        place(&outside, "leak.html", b"x");
        let Some(link) = aliased(&root, &outside) else {
            eprintln!("link creation unavailable here; the lexical gates are pinned above");
            return;
        };
        let via_link = link.join("leak.html");
        assert!(
            reasonix_core::pathguard::lexical_within(&root, &via_link),
            "the submitted spelling is inside the roots"
        );

        let launcher = Scripted::accepting();
        let err = open_with(
            &launcher,
            "linux",
            &via_link.to_string_lossy(),
            &root.to_string_lossy(),
            &[],
        )
        .expect_err("a link out of the roots is not an open");
        assert_eq!(err, OpenError::ResolvesOutside);
        assert!(launcher.calls().is_empty(), "the escape started nothing");
    }

    #[test]
    fn a_link_that_stays_inside_the_roots_still_opens() {
        let (_dir, base) = scratch();
        let root = base.join("ws");
        let docs = place(&root, "docs/index.html", b"x")
            .parent()
            .expect("parent")
            .to_path_buf();
        let Some(link) = aliased(&root, &docs) else {
            eprintln!("link creation unavailable here");
            return;
        };
        let via_link = link.join("index.html");
        let launcher = Scripted::accepting();
        let answer = open_with(
            &launcher,
            "linux",
            &via_link.to_string_lossy(),
            &root.to_string_lossy(),
            &[],
        )
        .expect("a link inside the roots opens its real file");
        assert!(answer.ends_with("index.html"), "{answer}");
        assert_eq!(launcher.calls()[0].0, "xdg-open");
    }

    #[test]
    fn a_granted_extra_root_admits_its_own_file() {
        let (_dir, base) = scratch();
        let root = base.join("ws");
        place(&root, "index.html", b"x");
        let granted = base.join("granted");
        let paper = place(&granted, "paper.pdf", b"x");
        let workspace = root.to_string_lossy().into_owned();
        let extra = vec![granted.to_string_lossy().into_owned()];

        let launcher = Scripted::accepting();
        let answer = open_with(
            &launcher,
            "windows",
            &paper.to_string_lossy(),
            &workspace,
            &extra,
        )
        .expect("a granted folder is inside the roots");
        assert_eq!(answer, paper.to_string_lossy().into_owned());
        assert_eq!(launcher.calls()[0].0, "rundll32");
        assert_eq!(launcher.calls()[0].1[0], WINDOWS_PROTOCOL_HANDLER);
        assert_eq!(launcher.calls()[0].1[1], answer);

        // The same file is refused once the grant is not handed over.
        let launcher = Scripted::accepting();
        let err = open_with(
            &launcher,
            "windows",
            &paper.to_string_lossy(),
            &workspace,
            &[],
        )
        .expect_err("no grant, no open");
        assert_eq!(err, OpenError::OutsideRoots);
        assert!(launcher.calls().is_empty());
    }

    #[test]
    fn a_url_opens_through_the_os_program_and_a_non_web_scheme_is_refused() {
        let launcher = Scripted::accepting();
        open_url_with(&launcher, "windows", "https://id.example.com/authorize?x=1")
            .expect("an https URL opens");
        assert_eq!(launcher.calls()[0].0, "rundll32");
        assert_eq!(
            launcher.calls()[0].1,
            vec![
                WINDOWS_PROTOCOL_HANDLER.to_owned(),
                "https://id.example.com/authorize?x=1".to_owned()
            ]
        );

        let launcher = Scripted::accepting();
        open_url_with(&launcher, "linux", "http://127.0.0.1:8/oauth/callback")
            .expect("an http URL opens");
        assert_eq!(launcher.calls()[0].0, "xdg-open");

        for named in [
            "",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://example.com/pub",
        ] {
            let launcher = Scripted::accepting();
            match open_url_with(&launcher, "linux", named) {
                Err(UrlOpenError::NotWeb { spelled }) => assert_eq!(spelled, named.trim()),
                other => panic!("expected NotWeb for {named:?}, got {other:?}"),
            }
            assert!(launcher.calls().is_empty(), "{named:?} started nothing");
        }
    }

    #[test]
    fn a_launch_failure_is_not_a_containment_refusal() {
        let (_dir, base) = scratch();
        let root = base.join("ws");
        let doc = place(&root, "page.html", b"x");
        let launcher = Scripted::ending(OpenError::Launch {
            kind: ErrorKind::PermissionDenied,
        });
        let err = open_with(
            &launcher,
            "linux",
            &doc.to_string_lossy(),
            &root.to_string_lossy(),
            &[],
        )
        .expect_err("the opener refused");
        assert_eq!(
            err,
            OpenError::Launch {
                kind: ErrorKind::PermissionDenied
            }
        );
        assert!(!matches!(
            err,
            OpenError::OutsideRoots | OpenError::ResolvesOutside
        ));
        assert_eq!(launcher.calls().len(), 1);
    }

    #[test]
    fn the_answer_is_the_file_the_opener_was_handed() {
        let (_dir, base) = scratch();
        let root = base.join("ws");
        place(&root, "deep/x.html", b"x");
        let doc = place(&root, "page.txt", b"x");
        let spelled = root.join("deep").join("..").join("page.txt");
        assert_ne!(spelled, doc, "the test hands the untidy spelling");
        let launcher = Scripted::accepting();
        let answer = open_with(
            &launcher,
            "linux",
            &spelled.to_string_lossy(),
            &root.to_string_lossy(),
            &[],
        )
        .expect("a txt file opens");
        assert_eq!(answer, doc.to_string_lossy().into_owned());
        assert!(!answer.contains(".."), "the caller sees the resolved path");
        assert_eq!(launcher.calls()[0].1, vec![answer]);
    }
}
