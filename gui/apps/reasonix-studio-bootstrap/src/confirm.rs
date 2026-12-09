//! Pre-overwrite confirmation prompt.
//!
//! When the bootstrap runs in an interactive terminal and `--yes` was not
//! passed, it asks once before touching any directory or registry entry. A
//! non-`y`/`Y` answer (including an empty line) cancels the run with exit
//! code 6. Non-TTY stdin (CI, pipes, redirects) and `--yes` skip the prompt so
//! unattended runs never hang.

use std::io::IsTerminal;
use std::path::Path;

/// Decision source for the legacy-overwrite confirmation.
pub trait ConfirmPrompt {
    /// `legacy` describes the legacy install about to be removed; `backup` is
    /// the planned backup destination. Returns `true` to proceed.
    fn proceed(&self, legacy: &str, backup: &Path) -> bool;
}

/// Reads one y/N answer from stdin. A non-`y`/`Y` answer cancels.
pub struct RealPrompt;

impl ConfirmPrompt for RealPrompt {
    fn proceed(&self, legacy: &str, backup: &Path) -> bool {
        use std::io::Write;
        // Non-TTY stdin (CI, pipes, redirects) means unattended: proceed
        // without asking so the run never hangs on a missing terminal.
        if !stdin_is_tty() {
            return true;
        }
        let mut stdout = std::io::stdout();
        let _ = write!(
            stdout,
            "将覆盖 {legacy}，旧版数据备份到 {}，继续？[y/N] ",
            backup.display()
        );
        let _ = stdout.flush();

        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).is_err() {
            return false;
        }
        matches!(line.trim(), "y" | "Y")
    }
}

/// Whether the bootstrap must ask before overwriting: a legacy install that
/// will be removed, without `--keep-old` and without `--yes`. The TTY check
/// itself lives in [`RealPrompt`] so tests can drive the prompt directly.
pub fn needs_confirmation(yes: bool, keep_old: bool, has_legacy: bool) -> bool {
    !yes && !keep_old && has_legacy
}

/// True when stdin is attached to an interactive terminal.
pub fn stdin_is_tty() -> bool {
    std::io::stdin().is_terminal()
}
