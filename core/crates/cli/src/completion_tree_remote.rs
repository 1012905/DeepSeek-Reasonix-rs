//! `remote` completion subtree.
//!
//! Parity target: `internal/frontend/cli/shell_completion.go:162-193`.

use crate::completion::{Flag, Spec, ValueKind};
use crate::completion_tree::HELP;

const ADD_FLAGS: &[Flag] = &[
    Flag {
        names: &[
            "--identity",
            "--jump",
            "--workspace",
            "--serve-install",
            "--passphrase-env",
            "--password-env",
        ],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    Flag {
        names: &["--use-ssh-config"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    HELP,
];
const CONNECT_FLAGS: &[Flag] = &[
    Flag {
        names: &["--workspace", "--local-port"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    Flag {
        names: &["--no-serve", "--open", "--forward-only"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    HELP,
];
const SERVE_ACTION_FLAGS: &[Flag] = &[
    Flag {
        names: &["--workspace", "-n"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    HELP,
];
const ATTACH_WORKSPACE_FLAGS: &[Flag] = &[
    Flag {
        names: &["--stdio"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    Flag {
        names: &["--workspace"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    HELP,
];

pub(crate) const REMOTE_SPEC: Spec = Spec {
    name: "remote",
    aliases: &[],
    flags: &[HELP],
    children: &[
        Spec {
            name: "add",
            aliases: &[],
            flags: ADD_FLAGS,
            children: &[],
        },
        Spec {
            name: "list",
            aliases: &["ls"],
            flags: &[HELP],
            children: &[],
        },
        Spec {
            name: "remove",
            aliases: &["rm"],
            flags: &[HELP],
            children: &[],
        },
        Spec {
            name: "import",
            aliases: &[],
            flags: &[
                Flag {
                    names: &["--all"],
                    kind: ValueKind::NoValue,
                    values: &[],
                },
                HELP,
            ],
            children: &[],
        },
        Spec {
            name: "test",
            aliases: &[],
            flags: &[HELP],
            children: &[],
        },
        Spec {
            name: "connect",
            aliases: &["open"],
            flags: CONNECT_FLAGS,
            children: &[],
        },
        Spec {
            name: "status",
            aliases: &[],
            flags: &[HELP],
            children: &[],
        },
        Spec {
            name: "forward",
            aliases: &[],
            flags: &[HELP],
            children: &[
                Spec {
                    name: "add",
                    aliases: &[],
                    flags: &[HELP],
                    children: &[],
                },
                Spec {
                    name: "remove",
                    aliases: &["rm"],
                    flags: &[HELP],
                    children: &[],
                },
                Spec {
                    name: "list",
                    aliases: &["ls"],
                    flags: &[HELP],
                    children: &[],
                },
            ],
        },
        Spec {
            name: "serve",
            aliases: &[],
            flags: &[HELP],
            children: &[
                Spec {
                    name: "start",
                    aliases: &[],
                    flags: SERVE_ACTION_FLAGS,
                    children: &[],
                },
                Spec {
                    name: "stop",
                    aliases: &[],
                    flags: SERVE_ACTION_FLAGS,
                    children: &[],
                },
                Spec {
                    name: "status",
                    aliases: &[],
                    flags: SERVE_ACTION_FLAGS,
                    children: &[],
                },
                Spec {
                    name: "logs",
                    aliases: &[],
                    flags: SERVE_ACTION_FLAGS,
                    children: &[],
                },
            ],
        },
        Spec {
            name: "fs",
            aliases: &[],
            flags: &[HELP],
            children: &[
                Spec {
                    name: "list",
                    aliases: &["ls"],
                    flags: &[HELP],
                    children: &[],
                },
                Spec {
                    name: "get",
                    aliases: &[],
                    flags: &[HELP],
                    children: &[],
                },
                Spec {
                    name: "put",
                    aliases: &[],
                    flags: &[HELP],
                    children: &[],
                },
            ],
        },
        Spec {
            name: "attach-workspace",
            aliases: &[],
            flags: ATTACH_WORKSPACE_FLAGS,
            children: &[],
        },
    ],
};
