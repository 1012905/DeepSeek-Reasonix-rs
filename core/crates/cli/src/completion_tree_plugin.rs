//! `plugin` completion subtree.
//!
//! Parity target: `internal/frontend/cli/shell_completion.go:194-205`.

use crate::completion::{Flag, Spec, ValueKind};
use crate::completion_tree::HELP;

const INSTALL_FLAGS: &[Flag] = &[
    Flag {
        names: &["--yes", "--dry-run", "--link", "--replace"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    Flag {
        names: &["--name"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    HELP,
];
const REMOVE_FLAGS: &[Flag] = &[
    Flag {
        names: &["--yes"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    HELP,
];

pub(crate) const PLUGIN_SPEC: Spec = Spec {
    name: "plugin",
    aliases: &[],
    flags: &[HELP],
    children: &[
        Spec {
            name: "install",
            aliases: &[],
            flags: INSTALL_FLAGS,
            children: &[],
        },
        Spec {
            name: "list",
            aliases: &[],
            flags: &[HELP],
            children: &[],
        },
        Spec {
            name: "show",
            aliases: &[],
            flags: &[HELP],
            children: &[],
        },
        Spec {
            name: "remove",
            aliases: &["uninstall"],
            flags: REMOVE_FLAGS,
            children: &[],
        },
        Spec {
            name: "enable",
            aliases: &[],
            flags: &[HELP],
            children: &[],
        },
        Spec {
            name: "disable",
            aliases: &[],
            flags: &[HELP],
            children: &[],
        },
        Spec {
            name: "doctor",
            aliases: &[],
            flags: &[HELP],
            children: &[],
        },
    ],
};
