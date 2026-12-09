//! argv precedence before flag parsing (docs/contracts/host.md §1.1).
//!
//! Three re-entry modes may take the process over before `flag.Parse` can
//! see the arguments, in this order:
//!
//! 1. the macOS bundle swap (`--reasonix-mac-update-handoff`),
//! 2. the staged-tree swap (`--reasonix-tree-handoff <plan>`),
//! 3. the scheduled child (`schedule exec <id>`).
//!
//! The order is the contract: a handoff child's argv belongs to the update
//! machinery, and parsing it as host flags would die on an undefined flag
//! while the parent reads EOF. Any argv whose first token is a handoff
//! argument is claimed by that handoff, so a malformed one answers there
//! instead of in the flag parser (§8.3).

/// The macOS bundle-swap handoff argument (Go `macUpdateHandoffArg`).
pub const MAC_HANDOFF_ARG: &str = "--reasonix-mac-update-handoff";
/// The staged-tree swap handoff argument (Go `treeHandoffArg`).
pub const TREE_HANDOFF_ARG: &str = "--reasonix-tree-handoff";

/// What the process was started as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precedence {
    /// A macOS bundle swap child.
    MacHandoff,
    /// A staged-tree swap child.
    TreeHandoff,
    /// The in-kernel scheduler's child.
    ScheduleExec,
    /// An ordinary host launch.
    Host,
}

/// Classifies argv the way `main` does before it parses any flag.
pub fn classify(args: &[String]) -> Precedence {
    let Some(first) = args.first() else {
        return Precedence::Host;
    };
    if first == MAC_HANDOFF_ARG {
        return Precedence::MacHandoff;
    }
    if first == TREE_HANDOFF_ARG {
        return Precedence::TreeHandoff;
    }
    if args.len() >= 2 && args[0] == "schedule" && args[1] == "exec" {
        return Precedence::ScheduleExec;
    }
    Precedence::Host
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_mac_handoff_claims_its_own_argv() {
        assert_eq!(
            classify(&argv(&[MAC_HANDOFF_ARG, "-to-version", "1.2.3"])),
            Precedence::MacHandoff
        );
    }

    #[test]
    fn a_tree_handoff_claims_its_own_argv() {
        assert_eq!(
            classify(&argv(&[TREE_HANDOFF_ARG, "C:/stage.handoff.json"])),
            Precedence::TreeHandoff
        );
    }

    #[test]
    fn a_scheduled_child_is_recognised_by_its_arguments() {
        assert_eq!(
            classify(&argv(&["schedule", "exec", "sch_x/1"])),
            Precedence::ScheduleExec
        );
        assert_eq!(
            classify(&argv(&["schedule", "exec"])),
            Precedence::ScheduleExec
        );
    }

    #[test]
    fn anything_else_is_an_ordinary_launch() {
        assert_eq!(classify(&argv(&["schedule", "list"])), Precedence::Host);
        assert_eq!(classify(&argv(&["exec", "schedule"])), Precedence::Host);
        assert_eq!(classify(&argv(&[])), Precedence::Host);
        assert_eq!(classify(&argv(&["-page", "dist"])), Precedence::Host);
    }

    #[test]
    fn a_handoff_with_the_wrong_argument_count_is_still_claimed() {
        // Go's predicates are arity-shaped (the tree handoff is exactly two
        // tokens); claiming the mode instead of falling through keeps a
        // malformed handoff argv out of the host's flag parser (§8.3).
        assert_eq!(
            classify(&argv(&[TREE_HANDOFF_ARG])),
            Precedence::TreeHandoff
        );
        assert_eq!(
            classify(&argv(&[TREE_HANDOFF_ARG, "a", "b"])),
            Precedence::TreeHandoff
        );
        assert_eq!(classify(&argv(&[MAC_HANDOFF_ARG])), Precedence::MacHandoff);
    }

    #[test]
    fn the_mac_handoff_wins_over_the_tree_handoff() {
        assert_eq!(
            classify(&argv(&[MAC_HANDOFF_ARG, TREE_HANDOFF_ARG])),
            Precedence::MacHandoff
        );
    }
}
