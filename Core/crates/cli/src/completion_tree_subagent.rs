//! `subagent` completion subtree.
//!
//! Parity target: `internal/frontend/cli/shell_completion.go:206-215, 308-313`.

use crate::completion::{Flag, Spec, ValueKind};
use crate::completion_tree::{DIR, EFFORT, HELP, MAX_STEPS, MODEL};

const SUBAGENT_FLAGS: &[Flag] = &[
    Flag {
        names: &[
            "--description",
            "--prompt",
            "--prompt-file",
            "--tools",
            "--color",
            "--dir",
        ],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    MODEL,
    EFFORT,
    HELP,
];
const CREATE_FLAGS: &[Flag] = &[
    SUBAGENT_FLAGS[0],
    MODEL,
    EFFORT,
    Flag {
        names: &["--scope"],
        kind: ValueKind::StaticValue,
        values: &["project", "global"],
    },
    HELP,
];
const DELETE_FLAGS: &[Flag] = &[
    Flag {
        names: &["--yes"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    DIR,
    HELP,
];
const TRY_FLAGS: &[Flag] = &[MODEL, MAX_STEPS, HELP];

pub(crate) const SUBAGENT_SPEC: Spec = Spec {
    name: "subagent",
    aliases: &[],
    flags: &[HELP],
    children: &[
        Spec {
            name: "list",
            aliases: &["ls"],
            flags: &[DIR, HELP],
            children: &[],
        },
        Spec {
            name: "create",
            aliases: &["new"],
            flags: CREATE_FLAGS,
            children: &[],
        },
        Spec {
            name: "edit",
            aliases: &["update"],
            flags: SUBAGENT_FLAGS,
            children: &[],
        },
        Spec {
            name: "delete",
            aliases: &["remove", "rm"],
            flags: DELETE_FLAGS,
            children: &[],
        },
        Spec {
            name: "try",
            aliases: &[],
            flags: TRY_FLAGS,
            children: &[],
        },
        Spec {
            name: "run",
            aliases: &[],
            flags: TRY_FLAGS,
            children: &[],
        },
    ],
};
