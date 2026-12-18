//! `doctor` completion subtree.
//!
//! Parity target: `internal/frontend/cli/shell_completion.go:280-293`.

use crate::completion::{Flag, Spec, ValueKind};
use crate::completion_tree::{DIR, HELP, JSON};

const ROOT_FLAGS: &[Flag] = &[JSON, HELP];
const REPAIR_FLAGS: &[Flag] = &[
    Flag {
        names: &["--root"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    Flag {
        names: &["--apply", "--project", "--json"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    HELP,
];
const SESSION_FLAGS: &[Flag] = &[
    Flag {
        names: &["--zip"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    Flag {
        names: &["--out"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    HELP,
];
const REDACT_FLAGS: &[Flag] = &[
    Flag {
        names: &["--dry-run", "--json"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    DIR,
    HELP,
];
const CAPABILITIES_FLAGS: &[Flag] = &[
    Flag {
        names: &["--root", "--timeout"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    Flag {
        names: &["--json", "--live"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    HELP,
];

pub(crate) const DOCTOR_SPEC: Spec = Spec {
    name: "doctor",
    aliases: &[],
    flags: ROOT_FLAGS,
    children: &[
        Spec {
            name: "sessions",
            aliases: &[],
            flags: ROOT_FLAGS,
            children: &[],
        },
        Spec {
            name: "repair",
            aliases: &[],
            flags: REPAIR_FLAGS,
            children: &[],
        },
        Spec {
            name: "quality",
            aliases: &[],
            flags: ROOT_FLAGS,
            children: &[],
        },
        Spec {
            name: "session",
            aliases: &[],
            flags: SESSION_FLAGS,
            children: &[],
        },
        Spec {
            name: "redact-sessions",
            aliases: &[],
            flags: REDACT_FLAGS,
            children: &[],
        },
        Spec {
            name: "capabilities",
            aliases: &[],
            flags: CAPABILITIES_FLAGS,
            children: &[],
        },
    ],
};
