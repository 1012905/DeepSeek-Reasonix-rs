//! Asking the operating system for one folder (Go `internal/frontend/serve`'s
//! `hub_picker.go`, `hub_picker_windows.go`, `hub_picker_other.go`).
//!
//! Three outcomes, each with its own identity: this OS has no picker, the helper
//! did not answer, and the person dismissed the dialog. Only the last is not a
//! failure — Go's arm writes nothing and exits zero for it, so reading an empty
//! answer as an error tells a caller a declined folder is a broken machine.

#[cfg(windows)]
use std::process::{Command, Stdio};

/// The program the Windows arm runs, as Go names it (hub_picker_windows.go:22).
pub const POWERSHELL_PROGRAM: &str = "powershell.exe";

/// The whole Windows picker: one fixed script body, never a formatted one.
/// Go leaves the dialog description untranslated; these are its bytes
/// (hub_picker_windows.go:12-19).
const WINDOWS_FOLDER_PICKER: &str = r#"[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName System.Windows.Forms
$dialog = [System.Windows.Forms.FolderBrowserDialog]::new()
$dialog.Description = '选择 Reasonix Studio 工作区'
$dialog.ShowNewFolderButton = $true
if ($args.Count -gt 0 -and (Test-Path -LiteralPath $args[0] -PathType Container)) { $dialog.SelectedPath = $args[0] }
if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { [Console]::Out.Write($dialog.SelectedPath) }
$dialog.Dispose()"#;

/// Every element the arm always passes: the fixed options, then the fixed script
/// as `-Command`'s operand. The caller's folder is never interpolated here.
const FIXED_ARGV: [&str; 7] = [
    "-NoProfile",
    "-NonInteractive",
    "-STA",
    "-WindowStyle",
    "Hidden",
    "-Command",
    WINDOWS_FOLDER_PICKER,
];

/// The argument vector the arm runs: [`FIXED_ARGV`] then `start_in`, which the
/// script reads as `$args[0]` behind a `Test-Path -LiteralPath` guard.
pub fn picker_argv(start_in: &str) -> Vec<String> {
    let mut argv = FIXED_ARGV
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect::<Vec<String>>();
    argv.push(start_in.to_owned());
    argv
}

/// Whether this OS can show a folder dialog at all. The capability route asks
/// this and must never open a dialog to answer it.
pub fn available() -> bool {
    #[cfg(windows)]
    {
        true
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Asks the person for a folder. A dismissal is [`Picked::Cancelled`], not an error.
pub fn pick(start_in: &str) -> Result<Picked, FolderPickerError> {
    #[cfg(windows)]
    {
        pick_with(&WindowsFolderPicker, start_in)
    }
    #[cfg(not(windows))]
    {
        let _ = start_in;
        Err(FolderPickerError::Unsupported)
    }
}

/// [`pick`] over an injected arm, so the contract is testable without a dialog
/// (Go holds the same seam as `var openLocalFolderPicker`, hub_picker.go:13).
pub fn pick_with(
    runner: &dyn FolderPickerRunner,
    start_in: &str,
) -> Result<Picked, FolderPickerError> {
    // The script pins the console to UTF-8 without a byte-order mark, so stdout
    // is text; Go's `strings.TrimSpace` is `str::trim`.
    let answer = String::from_utf8_lossy(&runner.stdout(&picker_argv(start_in))?)
        .trim()
        .to_owned();
    if answer.is_empty() {
        return Ok(Picked::Cancelled);
    }
    Ok(Picked::Selected(answer))
}

/// What asking for a folder produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picked {
    /// The folder chosen.
    Selected(String),
    /// The dialog was dismissed: stdout empty, exit zero.
    Cancelled,
}

/// Why no folder was answered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FolderPickerError {
    /// This OS has no picker (Go `errFolderPickerUnsupported`).
    #[error("native folder picker is unavailable")]
    Unsupported,
    /// The helper never started, so it said nothing.
    #[error("folder picker could not start: {reason}")]
    Launch { reason: String },
    /// The helper ran and exited non-zero.
    #[error("folder picker exited {code:?}")]
    Exited { code: Option<i32> },
}

/// Runs the fixed picker argv and returns stdout, as Go's `cmd.Output()` does.
pub trait FolderPickerRunner: Send + Sync {
    fn stdout(&self, argv: &[String]) -> Result<Vec<u8>, FolderPickerError>;
}

/// The production arm: one `powershell.exe` per question, no shell in front of it.
#[cfg(windows)]
struct WindowsFolderPicker;

#[cfg(windows)]
impl FolderPickerRunner for WindowsFolderPicker {
    fn stdout(&self, argv: &[String]) -> Result<Vec<u8>, FolderPickerError> {
        let mut command = Command::new(POWERSHELL_PROGRAM);
        command.args(argv);
        command.stdin(Stdio::null());
        command.stdout(Stdio::piped());
        // Go's `Output()` folds stderr into the exit error and shows none of it.
        command.stderr(Stdio::null());
        // CREATE_NO_WINDOW is Go's `SysProcAttr{HideWindow: true}`.
        crate::proctree::configure(&mut command);
        let output = command.output().map_err(|err| FolderPickerError::Launch {
            reason: err.to_string(),
        })?;
        if !output.status.success() {
            return Err(FolderPickerError::Exited {
                code: output.status.code(),
            });
        }
        Ok(output.stdout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// The script, transcribed line for line from hub_picker_windows.go:12-19.
    const SCRIPT_LINES: [&str; 8] = [
        "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)",
        "Add-Type -AssemblyName System.Windows.Forms",
        "$dialog = [System.Windows.Forms.FolderBrowserDialog]::new()",
        "$dialog.Description = '选择 Reasonix Studio 工作区'",
        "$dialog.ShowNewFolderButton = $true",
        "if ($args.Count -gt 0 -and (Test-Path -LiteralPath $args[0] -PathType Container)) { $dialog.SelectedPath = $args[0] }",
        "if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { [Console]::Out.Write($dialog.SelectedPath) }",
        "$dialog.Dispose()",
    ];

    /// The option tokens, in order, ahead of `-Command`.
    const OPTIONS: [&str; 6] = [
        "-NoProfile",
        "-NonInteractive",
        "-STA",
        "-WindowStyle",
        "Hidden",
        "-Command",
    ];

    /// A picker arm answering from a table, recording every argv it was handed.
    struct Scripted {
        calls: Mutex<Vec<Vec<String>>>,
        answer: Result<Vec<u8>, FolderPickerError>,
    }

    impl Scripted {
        fn printing(stdout: &[u8]) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                answer: Ok(stdout.to_vec()),
            }
        }

        fn ending(err: FolderPickerError) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                answer: Err(err),
            }
        }

        fn argv(&self) -> Vec<Vec<String>> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl FolderPickerRunner for Scripted {
        fn stdout(&self, argv: &[String]) -> Result<Vec<u8>, FolderPickerError> {
            self.calls.lock().unwrap().push(argv.to_vec());
            self.answer.clone()
        }
    }

    #[test]
    fn the_script_is_the_go_arm_line_for_line() {
        assert_eq!(WINDOWS_FOLDER_PICKER, SCRIPT_LINES.join("\n"));
        assert_eq!(WINDOWS_FOLDER_PICKER.lines().count(), SCRIPT_LINES.len());
        assert!(!WINDOWS_FOLDER_PICKER.contains('\r'));
    }

    #[test]
    fn the_dialog_offers_a_new_folder_and_keeps_the_go_description() {
        assert!(
            WINDOWS_FOLDER_PICKER.contains("$dialog.Description = '选择 Reasonix Studio 工作区'"),
            "the description line is Go's, untranslated"
        );
        assert!(WINDOWS_FOLDER_PICKER.contains("$dialog.ShowNewFolderButton = $true"));
        assert!(WINDOWS_FOLDER_PICKER.contains("[Console]::Out.Write($dialog.SelectedPath)"));
    }

    #[test]
    fn the_fixed_argv_is_options_then_script_then_one_positional() {
        assert_eq!(POWERSHELL_PROGRAM, "powershell.exe");
        let argv = picker_argv("C:/Users/me/project");
        assert_eq!(
            argv,
            vec![
                OPTIONS[0].to_owned(),
                OPTIONS[1].to_owned(),
                OPTIONS[2].to_owned(),
                OPTIONS[3].to_owned(),
                OPTIONS[4].to_owned(),
                OPTIONS[5].to_owned(),
                WINDOWS_FOLDER_PICKER.to_owned(),
                "C:/Users/me/project".to_owned(),
            ]
        );
        assert!(!argv[0].starts_with('/'), "no cmd-style shell wrapper");
    }

    #[test]
    fn a_caller_path_never_reaches_the_script_body() {
        for start_in in [
            "C:/real",
            r#"C:/x"; Write-Output pwned"#,
            "C:/x`whoami`",
            "C:/x$(Invoke-Expression (New-Object Net.WebClient))",
            "C:/x'; Stop-Process -Name explorer; '",
            "C:/x\r\n$dialog.Dispose()",
            "",
        ] {
            let argv = picker_argv(start_in);
            assert_eq!(argv.len(), 8, "argv {argv:?}");
            assert_eq!(&argv[..6], OPTIONS, "argv {argv:?}");
            assert_eq!(argv[6], WINDOWS_FOLDER_PICKER, "the script is fixed");
            assert_eq!(argv[7], start_in, "the caller owns one positional element");
            assert!(
                !WINDOWS_FOLDER_PICKER.contains(start_in) || start_in.is_empty(),
                "payload {start_in:?} appears in the script body"
            );
        }
        let guarded = WINDOWS_FOLDER_PICKER
            .match_indices("Test-Path -LiteralPath $args[0] -PathType Container")
            .count();
        assert_eq!(guarded, 1, "the positional is read only through the guard");
    }

    #[test]
    fn a_declined_dialog_is_an_empty_answer_and_not_a_failure() {
        for stdout in [b"".as_slice(), b"   \r\n".as_slice()] {
            let runner = Scripted::printing(stdout);
            assert_eq!(
                pick_with(&runner, "C:/Users/me"),
                Ok(Picked::Cancelled),
                "stdout {stdout:?}"
            );
            assert_eq!(runner.argv().len(), 1, "one dialog, no retry");
        }
    }

    #[test]
    fn a_chosen_folder_is_trimmed_and_kept_whole() {
        let runner = Scripted::printing(b"C:\\Users\\me\\project\r\n");
        assert_eq!(
            pick_with(&runner, "C:/Users/me"),
            Ok(Picked::Selected("C:\\Users\\me\\project".to_owned()))
        );
        assert_eq!(runner.argv()[0][7], "C:/Users/me");
    }

    #[test]
    fn a_non_zero_exit_is_not_read_as_a_declined_dialog() {
        let runner = Scripted::ending(FolderPickerError::Exited { code: Some(1) });
        let got = pick_with(&runner, "C:/Users/me");
        assert_eq!(got, Err(FolderPickerError::Exited { code: Some(1) }));
        assert!(
            !matches!(got, Ok(Picked::Cancelled)),
            "an exit is an answer"
        );
        assert_ne!(
            FolderPickerError::Exited { code: Some(1) },
            FolderPickerError::Unsupported
        );
    }

    #[test]
    fn a_launch_refusal_and_an_unsupported_os_are_two_answers() {
        let runner = Scripted::ending(FolderPickerError::Launch {
            reason: "not found".to_owned(),
        });
        let got = pick_with(&runner, "C:/Users/me");
        assert_eq!(
            got,
            Err(FolderPickerError::Launch {
                reason: "not found".to_owned()
            })
        );
        assert!(!matches!(got, Err(FolderPickerError::Unsupported)));
        assert_ne!(
            FolderPickerError::Launch {
                reason: String::new()
            },
            FolderPickerError::Unsupported
        );
    }

    #[test]
    fn the_unsupported_answer_reaches_the_caller_untouched() {
        let runner = Scripted::ending(FolderPickerError::Unsupported);
        assert_eq!(
            pick_with(&runner, "C:/Users/me"),
            Err(FolderPickerError::Unsupported)
        );
    }

    #[test]
    fn the_availability_answer_is_the_value_go_builds_per_os() {
        #[cfg(windows)]
        let want = true;
        #[cfg(not(windows))]
        let want = false;
        assert_eq!(available(), want);
    }

    #[cfg(windows)]
    #[test]
    fn the_windows_arm_declares_a_picker_without_running_one() {
        // `pick` would put up a real dialog: the arm's answer is the constant,
        // and the script is asserted above instead.
        assert!(available());
        assert_eq!(picker_argv("C:/").len(), 8);
    }

    #[cfg(not(windows))]
    #[test]
    fn the_arm_without_a_dialog_refuses_by_variant() {
        assert!(!available());
        let err = pick("C:/Users/me").expect_err("no picker on this OS");
        assert_eq!(err, FolderPickerError::Unsupported);
    }
}
