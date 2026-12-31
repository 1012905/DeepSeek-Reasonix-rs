//! The `[tools.shell]` bind (HOST-103): a stored declaration projected onto the
//! interpreter pin a construction spec carries, so every launch path hands the
//! shell tool the same argv instead of each composing its own.

use std::sync::Arc;

use reasonix_tools::wiring::{ShellCandidate, ShellConfine, ShellPin};

/// Go `boot` resolves `ShellDiscovery` from the stored `[tools.shell]`
/// before it constructs the shell tool (`assembly/boot/build.go:284-304`): an undeclared
/// pin leaves the tool's lazy host detection; a declared one carries this
/// machine's interpreters and the sandbox's confine question.
pub fn declared_shell_pin(
    prefer: &str,
    path: &str,
    args: &[String],
    bash_mode: &str,
) -> Option<ShellPin> {
    let prefer = prefer.trim().to_ascii_lowercase();
    let path = path.trim().to_owned();
    if (prefer.is_empty() || prefer == "auto") && path.is_empty() && args.is_empty() {
        return None;
    }
    Some(ShellPin {
        prefer,
        path,
        args: args.to_vec(),
        candidates: detected_candidates(),
        confine: bash_confine(bash_mode),
    })
}

/// The interpreters a pin may resolve onto (Go `sandbox.DetectShells`), narrowed
/// to the kinds `set_shell` has a word for: offering a `cmd`, `wsl`, `zsh` or
/// `fish` row binds a card that answers with a refusal.
fn detected_candidates() -> Vec<ShellCandidate> {
    reasonix_platform::terminal::shells()
        .into_iter()
        .filter(|choice| matches!(choice.kind.as_str(), "bash" | "pwsh" | "powershell"))
        .map(|choice| ShellCandidate {
            kind: choice.kind,
            path: choice.path,
            args: choice.args.unwrap_or_default(),
        })
        .collect()
}

/// Go `BashConfine` (`shell_confine_windows.go:20`): the filter exists only on
/// the enforce arm, and Go's all-true arm is what it returns when no restricted
/// token can be minted. This build mints none — `Spec` carries no `GrantSID` —
/// so enforcement rests on the bash seam's refusal, not on a path filter.
fn bash_confine(bash_mode: &str) -> Option<ShellConfine> {
    (bash_mode == "enforce").then(|| Arc::new(|_path: &str| true) as ShellConfine)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declaration(prefer: &str, path: &str, args: &[&str]) -> Option<ShellPin> {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        declared_shell_pin(prefer, path, &args, "off")
    }

    #[test]
    fn a_silent_declaration_asks_nothing_of_the_launch() {
        for (prefer, path, args) in [
            ("", "", &[][..]),
            ("auto", "", &[][..]),
            ("  AUTO  ", "  ", &[][..]),
        ] {
            assert!(
                declaration(prefer, path, args).is_none(),
                "{prefer:?} {path:?} pins no interpreter"
            );
        }
    }

    #[test]
    fn a_declared_launcher_survives_the_projection() {
        let pin = declaration("  PWSH ", "  ", &["-l"]).expect("an argument list is a declaration");
        assert_eq!(
            pin.prefer, "pwsh",
            "the stored word is lowercased, not reworded"
        );
        assert_eq!(pin.path, "", "surrounding space is not part of the pin");
        assert_eq!(pin.args, vec![String::from("-l")]);
        assert!(
            pin.confine.is_none(),
            "an off mode asks no confine question"
        );
    }

    #[test]
    fn only_the_enforce_arm_asks_the_confine_question() {
        let args: Vec<String> = Vec::new();
        assert!(
            declared_shell_pin("bash", "", &args, "off")
                .expect("a preferred family is a declaration")
                .confine
                .is_none()
        );
        let enforce = declared_shell_pin("bash", "", &args, "enforce")
            .expect("a preferred family is a declaration")
            .confine
            .expect("the enforce arm carries the filter");
        assert!(enforce("C:\\anything\\bash.exe"));
    }
}
