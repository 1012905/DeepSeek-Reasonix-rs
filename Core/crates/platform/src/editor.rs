//! Opening a workspace in the editor this machine already has (Go
//! `internal/platform/editor`): the five families it searches and the detached
//! launch. Nothing is installed and nothing is guessed past a family it cannot name.
//!
//! Discovery answers for an injected machine, the way `terminal::shells` does, so
//! every OS arm is pinned on whichever host runs the suite; only the launch is
//! cfg-bound, and a test replaces it so no process ever starts in CI.

use std::io::ErrorKind;
use std::path::Path;

/// The system-wide folder macOS installs app bundles into (Go `host.applications`).
pub const APPLICATIONS_DIR: &str = "/Applications";

/// Which editor a workspace opens in. `name` is what a surface says, because a
/// machine with several has no obvious answer and "opened in your editor" is not one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    /// The family's display name, or the configured program's own file name.
    pub name: String,
    /// The program [`open`] starts.
    pub executable: String,
}

/// Why no editor opened, as the caller has to tell the arms apart.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EditorError {
    /// None of the families is here and nothing was configured (Go `ErrNoEditor`).
    #[error("no code editor was found on this machine")]
    NotInstalled,
    /// Somebody named an editor and that name is no executable on this machine.
    #[error("the configured editor {configured:?} is not an executable on this machine")]
    ConfiguredUnusable { configured: String },
    /// The workspace is not on disk, so there is nothing to open.
    #[error("workspace {path:?} is not present on this machine")]
    WorkspaceMissing { path: String },
    /// The workspace path is not a directory.
    #[error("workspace {path:?} is not a directory this machine can open")]
    WorkspaceNotDirectory { path: String },
    /// The editor process never started.
    #[error("the editor could not start ({kind:?})")]
    Launch { kind: ErrorKind },
}

/// One editor family: how it is spelled on PATH, and where its installer puts it
/// when PATH has nothing (Go `family`).
struct Family {
    name: &'static str,
    command: &'static str,
    windows: &'static str,
    darwin: &'static str,
}

/// VS Code first because most of these are forks of it, then the forks in the
/// order they are likely to be somebody's only editor.
const FAMILIES: [Family; 5] = [
    Family {
        name: "Visual Studio Code",
        command: "code",
        windows: r"Programs\Microsoft VS Code\Code.exe",
        darwin: "Visual Studio Code.app/Contents/Resources/app/bin/code",
    },
    Family {
        name: "VS Code Insiders",
        command: "code-insiders",
        windows: r"Programs\Microsoft VS Code Insiders\Code - Insiders.exe",
        darwin: "Visual Studio Code - Insiders.app/Contents/Resources/app/bin/code",
    },
    Family {
        name: "Cursor",
        command: "cursor",
        windows: r"Programs\cursor\Cursor.exe",
        darwin: "Cursor.app/Contents/Resources/app/bin/cursor",
    },
    Family {
        name: "Windsurf",
        command: "windsurf",
        windows: r"Programs\Windsurf\Windsurf.exe",
        darwin: "Windsurf.app/Contents/Resources/app/bin/windsurf",
    },
    Family {
        name: "VSCodium",
        command: "codium",
        windows: r"Programs\VSCodium\VSCodium.exe",
        darwin: "VSCodium.app/Contents/Resources/app/bin/codium",
    },
];

type Getenv<'a> = &'a dyn Fn(&str) -> Option<String>;
type Look<'a> = &'a dyn Fn(&str) -> Option<String>;
type Present<'a> = &'a dyn Fn(&Path) -> bool;

/// The machine facts one search reads. `os` is the `std::env::consts::OS`
/// spelling, so the macOS arm is `"macos"` where Go writes `"darwin"`.
struct Machine<'a> {
    os: &'a str,
    getenv: Getenv<'a>,
    look: Look<'a>,
    present: Present<'a>,
}

/// Answers which editor this machine will use, reading the live process.
pub fn discover(configured: &str) -> Result<Spec, EditorError> {
    let getenv = |name: &str| std::env::var(name).ok();
    let look = |name: &str| crate::terminal::look_path(name);
    let present = |path: &Path| runnable_file(path);
    discover_with(configured, std::env::consts::OS, &getenv, &look, &present)
}

/// [`discover`] over a named machine — the seam Go passes as its `host` argument,
/// so a test pins one OS's search while the suite runs on another.
pub fn discover_with(
    configured: &str,
    os: &str,
    getenv: Getenv<'_>,
    look: Look<'_>,
    present: Present<'_>,
) -> Result<Spec, EditorError> {
    let machine = Machine {
        os,
        getenv,
        look,
        present,
    };
    let named = configured.trim();
    if !named.is_empty() {
        // A configured editor is the only candidate: a person who names one is
        // never second-guessed by a search that finds something else first.
        let found =
            resolve_configured(named, &machine).ok_or_else(|| EditorError::ConfiguredUnusable {
                configured: named.to_owned(),
            })?;
        return Ok(Spec {
            name: file_name(&found),
            executable: found,
        });
    }
    for family in FAMILIES {
        if let Some(path) = family.find(&machine) {
            return Ok(Spec {
                name: family.name.to_owned(),
                executable: path,
            });
        }
    }
    Err(EditorError::NotInstalled)
}

/// An absolute name is itself, a bare one is whatever PATH resolves it to.
fn resolve_configured(configured: &str, machine: &Machine<'_>) -> Option<String> {
    let path = Path::new(configured);
    if path.is_absolute() {
        return (machine.present)(path).then(|| configured.to_owned());
    }
    (machine.look)(configured)
}

impl Family {
    /// The installer's own path first, PATH last on Windows, where `code` is a
    /// `.cmd` shim and starting the placed executable avoids a shell.
    fn find(&self, machine: &Machine<'_>) -> Option<String> {
        self.installed(machine)
            .into_iter()
            .find(|candidate| (machine.present)(Path::new(candidate)))
            .or_else(|| (machine.look)(self.command))
    }

    /// Where this OS's installer puts this editor; Linux has no placed path to
    /// search, so only PATH answers there.
    fn installed(&self, machine: &Machine<'_>) -> Vec<String> {
        match machine.os {
            "windows" => [
                (machine.getenv)("LOCALAPPDATA").unwrap_or_default(),
                (machine.getenv)("ProgramFiles").unwrap_or_default(),
            ]
            .into_iter()
            .filter(|root| !root.is_empty())
            .map(|root| join_os(machine.os, &root, self.windows))
            .collect(),
            "macos" => {
                let mut out = vec![join_os(machine.os, APPLICATIONS_DIR, self.darwin)];
                let home = (machine.getenv)("HOME").unwrap_or_default();
                if !home.is_empty() {
                    let per_user = join_os(machine.os, &home, "Applications");
                    out.push(join_os(machine.os, &per_user, self.darwin));
                }
                out
            }
            _ => Vec::new(),
        }
    }
}

/// Joins two path pieces in the separator this OS spells, so a Windows candidate
/// is the same bytes whether the suite runs on Windows or elsewhere.
fn join_os(os: &str, root: &str, rest: &str) -> String {
    let sep = if os == "windows" { '\\' } else { '/' };
    let root = root.trim_end_matches(['/', '\\']);
    let rest = rest.trim_matches(['/', '\\']);
    if root.is_empty() {
        return rest.to_owned();
    }
    format!("{root}{sep}{rest}")
}

/// What a surface says the editor is called: the program's own file name.
fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned())
}

/// Whether this OS would run `path`: a real file rather than a directory.
fn runnable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|info| !info.is_dir())
}

/// The whole argument vector one launch carries: the workspace as a single
/// positional, never a string a shell would read.
pub fn launch_argv(dir: &str) -> Vec<String> {
    vec![dir.to_owned()]
}

/// Starts `spec` on `dir` and returns once the process has started.
pub fn open(spec: &Spec, dir: &str) -> Result<(), EditorError> {
    open_with(&SystemEditor, spec, dir)
}

/// [`open`] over an injected launcher, so the contract is testable without a
/// window ever appearing (Go holds the same seam as `var start` in `opendoc`).
pub fn open_with(launcher: &dyn EditorLauncher, spec: &Spec, dir: &str) -> Result<(), EditorError> {
    if spec.executable.trim().is_empty() {
        return Err(EditorError::NotInstalled);
    }
    match std::fs::metadata(dir) {
        Err(_) => {
            return Err(EditorError::WorkspaceMissing {
                path: dir.to_owned(),
            });
        }
        Ok(info) if !info.is_dir() => {
            return Err(EditorError::WorkspaceNotDirectory {
                path: dir.to_owned(),
            });
        }
        Ok(_) => {}
    }
    launcher.start(
        &spec.executable,
        &launch_argv(dir),
        Path::new(&std::env::temp_dir()),
    )
}

/// Starts a detached editor. Kept small so the deciding code above is testable.
pub trait EditorLauncher {
    /// Runs `program` with `argv` from `work_dir`, returning once it has started.
    fn start(&self, program: &str, argv: &[String], work_dir: &Path) -> Result<(), EditorError>;
}

/// The production arm: one `Command::new`, argv exactly as built, no shell in front.
struct SystemEditor;

impl EditorLauncher for SystemEditor {
    fn start(&self, program: &str, argv: &[String], work_dir: &Path) -> Result<(), EditorError> {
        let mut command = std::process::Command::new(program);
        command.args(argv);
        // Not the workspace: an editor that inherits it holds a handle on the
        // directory, which is what stops Windows renaming or deleting it later.
        command.current_dir(work_dir);
        let mut child = command
            .spawn()
            .map_err(|err| EditorError::Launch { kind: err.kind() })?;
        // Reaped rather than left a zombie; the editor outlives this request.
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

    /// Every family's four spellings, transcribed from editor.go:40-71.
    const TABLE: [(&str, &str, &str, &str); 5] = [
        (
            "Visual Studio Code",
            "code",
            r"Programs\Microsoft VS Code\Code.exe",
            "Visual Studio Code.app/Contents/Resources/app/bin/code",
        ),
        (
            "VS Code Insiders",
            "code-insiders",
            r"Programs\Microsoft VS Code Insiders\Code - Insiders.exe",
            "Visual Studio Code - Insiders.app/Contents/Resources/app/bin/code",
        ),
        (
            "Cursor",
            "cursor",
            r"Programs\cursor\Cursor.exe",
            "Cursor.app/Contents/Resources/app/bin/cursor",
        ),
        (
            "Windsurf",
            "windsurf",
            r"Programs\Windsurf\Windsurf.exe",
            "Windsurf.app/Contents/Resources/app/bin/windsurf",
        ),
        (
            "VSCodium",
            "codium",
            r"Programs\VSCodium\VSCodium.exe",
            "VSCodium.app/Contents/Resources/app/bin/codium",
        ),
    ];

    /// A machine whose facts a test owns: env, PATH, and which files are there.
    struct Fake {
        os: &'static str,
        env: Vec<(&'static str, &'static str)>,
        on_path: Vec<(&'static str, &'static str)>,
        present: Vec<String>,
    }

    impl Fake {
        fn bare() -> Self {
            Self {
                os: "linux",
                env: Vec::new(),
                on_path: Vec::new(),
                present: Vec::new(),
            }
        }

        /// Runs the search against exactly these machine facts.
        fn discover(&self, configured: &str) -> Result<Spec, EditorError> {
            let getenv = |name: &str| {
                self.env
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            };
            let look = |name: &str| {
                self.on_path
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            };
            let present = |path: &Path| self.present.iter().any(|p| Path::new(p) == path);
            discover_with(configured, self.os, &getenv, &look, &present)
        }
    }

    /// A launcher that records what it was handed and answers from a fixed arm.
    struct Scripted {
        calls: Mutex<Vec<(String, Vec<String>, String)>>,
        answer: Result<(), EditorError>,
    }

    impl Scripted {
        fn accepting() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                answer: Ok(()),
            }
        }

        fn ending(err: EditorError) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                answer: Err(err),
            }
        }

        fn calls(&self) -> Vec<(String, Vec<String>, String)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl EditorLauncher for Scripted {
        fn start(
            &self,
            program: &str,
            argv: &[String],
            work_dir: &Path,
        ) -> Result<(), EditorError> {
            self.calls.lock().unwrap().push((
                program.to_owned(),
                argv.to_vec(),
                work_dir.to_string_lossy().into_owned(),
            ));
            self.answer.clone()
        }
    }

    #[test]
    fn the_family_table_is_go_search_order_spelled_byte_for_byte() {
        let names: Vec<&str> = FAMILIES.iter().map(|family| family.name).collect();
        assert_eq!(
            names,
            vec![
                "Visual Studio Code",
                "VS Code Insiders",
                "Cursor",
                "Windsurf",
                "VSCodium",
            ]
        );
        for (index, (name, command, windows, darwin)) in TABLE.into_iter().enumerate() {
            let family = &FAMILIES[index];
            assert_eq!(
                (family.name, family.command),
                (name, command),
                "row {index}"
            );
            assert_eq!(family.windows, windows, "row {index}");
            assert_eq!(family.darwin, darwin, "row {index}");
        }
    }

    #[test]
    fn a_configured_editor_is_the_only_candidate() {
        let fake = Fake {
            os: "windows",
            env: vec![("LOCALAPPDATA", r"C:\Users\me\AppData\Local")],
            on_path: vec![
                ("code", r"C:\shim\code.cmd"),
                ("/opt/my-editor.exe", "/opt/my-editor.exe"),
            ],
            present: vec![
                "/opt/my-editor.exe".to_owned(),
                r"C:\Users\me\AppData\Local\Programs\Microsoft VS Code\Code.exe".to_owned(),
            ],
        };
        let spec = fake.discover("/opt/my-editor.exe").expect("configured");
        assert_eq!(spec.executable, "/opt/my-editor.exe");
        assert_eq!(spec.name, "my-editor.exe", "Go answers filepath.Base");
    }

    #[test]
    fn a_configured_name_that_resolves_to_nothing_answers_its_own_variant() {
        let fake = Fake {
            os: "windows",
            env: Vec::new(),
            on_path: vec![("code", r"C:\shim\code.cmd")],
            present: Vec::new(),
        };
        let err = fake
            .discover(r"C:\Editors\nope.exe")
            .expect_err("an absolute name that is not there");
        assert!(
            matches!(err, EditorError::ConfiguredUnusable { configured: ref name } if name == r"C:\Editors\nope.exe"),
            "{err:?}"
        );
        assert_ne!(err, EditorError::NotInstalled);
        // Bare names go through PATH, and PATH saying nothing is that failure.
        let err = fake
            .discover("not-an-editor")
            .expect_err("PATH has nothing");
        assert!(matches!(err, EditorError::ConfiguredUnusable { .. }));
    }

    #[test]
    fn a_bare_machine_answers_the_typed_not_installed_variant() {
        for os in ["windows", "macos", "linux"] {
            let fake = Fake { os, ..Fake::bare() };
            let err = fake.discover("").expect_err("nothing installed");
            assert_eq!(err, EditorError::NotInstalled, "os {os}");
            let err = fake.discover("   ").expect_err("blank is unset");
            assert_eq!(err, EditorError::NotInstalled, "os {os}");
        }
    }

    #[test]
    fn installer_paths_are_searched_before_path() {
        let placed = r"C:\Users\me\AppData\Local\Programs\Microsoft VS Code\Code.exe";
        let fake = Fake {
            os: "windows",
            env: vec![("LOCALAPPDATA", r"C:\Users\me\AppData\Local")],
            on_path: vec![("code", r"C:\shim\code.cmd")],
            present: vec![placed.to_owned()],
        };
        let spec = fake.discover("").expect("VS Code is installed");
        assert_eq!(spec.executable, placed, "the .cmd shim must not win");
        assert_eq!(spec.name, "Visual Studio Code");

        // The placed path is searched under both roots Go names, in order.
        let fake = Fake {
            os: "windows",
            env: vec![("ProgramFiles", r"C:\Program Files")],
            on_path: Vec::new(),
            present: vec![r"C:\Program Files\Programs\VSCodium\VSCodium.exe".to_owned()],
        };
        let spec = fake.discover("").expect("VSCodium is in ProgramFiles");
        assert_eq!(spec.name, "VSCodium");
    }

    #[test]
    fn the_per_user_application_folder_is_searched_after_the_system_one() {
        let system = "/Applications/Cursor.app/Contents/Resources/app/bin/cursor";
        let fake = Fake {
            os: "macos",
            env: vec![("HOME", "/home/me")],
            on_path: Vec::new(),
            present: vec![system.to_owned()],
        };
        assert_eq!(fake.discover("").expect("system").executable, system);

        let per_user = "/home/me/Applications/Cursor.app/Contents/Resources/app/bin/cursor";
        let fake = Fake {
            present: vec![per_user.to_owned()],
            ..fake
        };
        assert_eq!(fake.discover("").expect("per-user").executable, per_user);
    }

    #[test]
    fn path_answers_when_no_installer_path_exists() {
        let fake = Fake {
            os: "linux",
            env: vec![("HOME", "/home/me")],
            on_path: vec![("codium", "/usr/bin/codium")],
            // The macOS spelling of the same family is runnable here, and Linux
            // has no placed path to search, so only PATH can answer.
            present: vec![
                "/Applications/VSCodium.app/Contents/Resources/app/bin/codium".to_owned(),
            ],
        };
        let spec = fake.discover("").expect("PATH has codium");
        assert_eq!(spec.name, "VSCodium", "the family names the answer");
        assert_eq!(spec.executable, "/usr/bin/codium");
    }

    #[test]
    fn a_directory_never_counts_as_an_installed_editor() {
        let dir = crate::test_support::tempdir();
        assert!(!runnable_file(dir.path()), "a directory is not an editor");
        let file = dir.path().join("editor");
        std::fs::write(&file, b"x").expect("write");
        assert!(runnable_file(&file), "a file is whatever the OS runs");
    }

    #[test]
    fn open_hands_the_workspace_as_one_argument_to_the_named_program() {
        let dir = crate::test_support::tempdir();
        let workspace = dir.path().to_string_lossy().into_owned();
        let launcher = Scripted::accepting();
        let spec = Spec {
            name: "Visual Studio Code".to_owned(),
            executable: "C:/VSCode/Code.exe".to_owned(),
        };
        open_with(&launcher, &spec, &workspace).expect("launched");
        let calls = launcher.calls();
        assert_eq!(calls.len(), 1, "one launch, no retry");
        assert_eq!(calls[0].0, "C:/VSCode/Code.exe");
        assert_eq!(calls[0].1, vec![workspace.clone()]);
        assert_eq!(launch_argv(&workspace), vec![workspace]);
    }

    #[test]
    fn a_caller_string_never_alters_the_constructed_argv() {
        let dir = crate::test_support::tempdir();
        let hostile = dir.path().join("a & b `id` $(id) ; calc");
        std::fs::create_dir(&hostile).expect("a metacharacter-named directory");
        let hostile = hostile.to_string_lossy().into_owned();
        let launcher = Scripted::accepting();
        let spec = Spec {
            name: "Cursor".to_owned(),
            executable: "cursor".to_owned(),
        };
        open_with(&launcher, &spec, &hostile).expect("started");
        let calls = launcher.calls();
        assert_eq!(calls.len(), 1, "one launch, no retry");
        assert_eq!(
            calls[0].0, "cursor",
            "the program is the discovered executable"
        );
        assert_eq!(
            calls[0].1,
            vec![hostile],
            "the caller owns exactly one element"
        );

        // A payload holding the characters a directory name cannot carry still
        // arrives whole: nothing is ever split, escaped, or wrapped in a shell.
        for payload in [
            r#"C:\ws"; calc.exe"#,
            "C:/ws/$(id).html",
            "C:/ws/`;rm -rf /`",
            "C:/ws/a|b",
        ] {
            let argv = launch_argv(payload);
            assert_eq!(argv, vec![payload.to_owned()], "payload {payload:?}");
            for element in &argv {
                assert!(
                    !matches!(element.as_str(), "/c" | "/C" | "-c"),
                    "no cmd wrapper"
                );
            }
        }
    }

    #[test]
    fn the_launched_editor_is_not_left_holding_the_workspace() {
        let dir = crate::test_support::tempdir();
        let workspace = dir.path().to_string_lossy().into_owned();
        let launcher = Scripted::accepting();
        let spec = Spec {
            name: "Cursor".to_owned(),
            executable: "cursor".to_owned(),
        };
        open_with(&launcher, &spec, &workspace).expect("started");
        let work_dir = &launcher.calls()[0].2;
        assert_ne!(
            work_dir, &workspace,
            "the editor must not hold the workspace"
        );
        assert_eq!(
            Path::new(work_dir),
            Path::new(&std::env::temp_dir()),
            "Go starts from os.TempDir()"
        );
    }

    #[test]
    fn a_spec_with_no_executable_is_not_installed_not_a_launch_failure() {
        let dir = crate::test_support::tempdir();
        let launcher = Scripted::accepting();
        let spec = Spec {
            name: "nothing".to_owned(),
            executable: "   ".to_owned(),
        };
        let err = open_with(&launcher, &spec, &dir.path().to_string_lossy())
            .expect_err("no program to start");
        assert_eq!(err, EditorError::NotInstalled);
        assert!(launcher.calls().is_empty(), "nothing was started");
    }

    #[test]
    fn a_workspace_that_is_a_file_answers_its_own_variant() {
        let dir = crate::test_support::tempdir();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"x").expect("write");
        let launcher = Scripted::accepting();
        let spec = Spec {
            name: "Cursor".to_owned(),
            executable: "cursor".to_owned(),
        };
        let err = open_with(&launcher, &spec, &file.to_string_lossy()).expect_err("a file");
        assert!(
            matches!(err, EditorError::WorkspaceNotDirectory { .. }),
            "{err:?}"
        );
        assert!(!matches!(err, EditorError::Launch { .. }));
        assert!(launcher.calls().is_empty());
    }

    #[test]
    fn a_missing_workspace_answers_its_own_variant() {
        let dir = crate::test_support::tempdir();
        let absent = dir.path().join("gone");
        let launcher = Scripted::accepting();
        let spec = Spec {
            name: "Cursor".to_owned(),
            executable: "cursor".to_owned(),
        };
        let err = open_with(&launcher, &spec, &absent.to_string_lossy()).expect_err("absent");
        assert!(
            matches!(err, EditorError::WorkspaceMissing { .. }),
            "{err:?}"
        );
        assert_ne!(
            err,
            EditorError::WorkspaceNotDirectory {
                path: "x".to_owned()
            }
        );
        assert!(launcher.calls().is_empty());
    }

    #[test]
    fn a_failed_launch_keeps_its_own_identity() {
        let dir = crate::test_support::tempdir();
        let launcher = Scripted::ending(EditorError::Launch {
            kind: ErrorKind::PermissionDenied,
        });
        let spec = Spec {
            name: "Cursor".to_owned(),
            executable: "cursor".to_owned(),
        };
        let err = open_with(&launcher, &spec, &dir.path().to_string_lossy())
            .expect_err("the launch failed");
        assert_eq!(
            err,
            EditorError::Launch {
                kind: ErrorKind::PermissionDenied
            }
        );
        assert!(!matches!(err, EditorError::NotInstalled));
        assert_eq!(launcher.calls().len(), 1);
    }
}
