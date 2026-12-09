//! `task` completion subtree.
//!
//! Parity target: `internal/frontend/cli/shell_completion.go:233-259, 339-400`.

use crate::completion::{Flag, Spec, ValueKind};
use crate::completion_tree::{DIR, HELP, JSON};

const MACHINE_LIST_FLAGS: &[Flag] = &[
    JSON,
    Flag {
        names: &["--dir", "--project-root"],
        kind: ValueKind::PathValue,
        values: &[],
    },
    Flag {
        names: &["--session"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    HELP,
];
const LIST_FLAGS: &[Flag] = &[JSON, DIR, HELP];
const EVENTS_FLAGS: &[Flag] = &[
    Flag {
        names: &["--json", "--jsonl", "--follow"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    DIR,
    Flag {
        names: &["--after"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    HELP,
];
const CONTROL_FLAGS: &[Flag] = &[
    JSON,
    DIR,
    Flag {
        names: &["--expected-version", "--reason", "--idempotency-key"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    HELP,
];
const REQUEUE_FLAGS: &[Flag] = &[
    JSON,
    DIR,
    Flag {
        names: &["--expected-version", "--idempotency-key"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    HELP,
];
const TMUX_ATTACH_FLAGS: &[Flag] = &[
    JSON,
    DIR,
    Flag {
        names: &["--session"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    HELP,
];

pub(crate) const TASK_SPEC: Spec = Spec {
    name: "task",
    aliases: &[],
    flags: &[HELP],
    children: &[
        Spec {
            name: "list",
            aliases: &[],
            flags: MACHINE_LIST_FLAGS,
            children: &[],
        },
        Spec {
            name: "show",
            aliases: &[],
            flags: MACHINE_LIST_FLAGS,
            children: &[],
        },
        Spec {
            name: "monitor",
            aliases: &[],
            flags: &[HELP],
            children: &[
                Spec {
                    name: "list",
                    aliases: &[],
                    flags: LIST_FLAGS,
                    children: &[],
                },
                Spec {
                    name: "status",
                    aliases: &[],
                    flags: LIST_FLAGS,
                    children: &[],
                },
                Spec {
                    name: "events",
                    aliases: &[],
                    flags: EVENTS_FLAGS,
                    children: &[],
                },
                Spec {
                    name: "stop",
                    aliases: &[],
                    flags: CONTROL_FLAGS,
                    children: &[],
                },
                Spec {
                    name: "cancel",
                    aliases: &[],
                    flags: CONTROL_FLAGS,
                    children: &[],
                },
                Spec {
                    name: "requeue",
                    aliases: &[],
                    flags: REQUEUE_FLAGS,
                    children: &[],
                },
                Spec {
                    name: "open-session",
                    aliases: &[],
                    flags: LIST_FLAGS,
                    children: &[],
                },
            ],
        },
        Spec {
            name: "status",
            aliases: &[],
            flags: LIST_FLAGS,
            children: &[],
        },
        Spec {
            name: "events",
            aliases: &[],
            flags: EVENTS_FLAGS,
            children: &[],
        },
        Spec {
            name: "stop",
            aliases: &[],
            flags: CONTROL_FLAGS,
            children: &[],
        },
        Spec {
            name: "cancel",
            aliases: &[],
            flags: CONTROL_FLAGS,
            children: &[],
        },
        Spec {
            name: "requeue",
            aliases: &[],
            flags: REQUEUE_FLAGS,
            children: &[],
        },
        Spec {
            name: "open-session",
            aliases: &[],
            flags: LIST_FLAGS,
            children: &[],
        },
        Spec {
            name: "tmux",
            aliases: &[],
            flags: &[HELP],
            children: &[
                Spec {
                    name: "attach",
                    aliases: &[],
                    flags: TMUX_ATTACH_FLAGS,
                    children: &[],
                },
                Spec {
                    name: "status",
                    aliases: &[],
                    flags: LIST_FLAGS,
                    children: &[],
                },
                Spec {
                    name: "open",
                    aliases: &[],
                    flags: LIST_FLAGS,
                    children: &[],
                },
                Spec {
                    name: "detach",
                    aliases: &[],
                    flags: LIST_FLAGS,
                    children: &[],
                },
            ],
        },
    ],
};
