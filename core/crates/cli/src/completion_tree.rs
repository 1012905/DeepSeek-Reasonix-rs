//! Static completion registry: the frozen command/flag tree.
//!
//! Parity target: `internal/frontend/cli/shell_completion.go:87-278`, with the
//! per-command flag tables from `composition.go`, `catalogs_*.go`, and the
//! `completionTask*`/`subagent`/`session`/`hook` helpers in the same package.
//! The `remote`, `plugin`, `subagent`, `doctor`, and `task` subtrees live in
//! their own sibling modules.

use crate::completion::{Flag, Spec, ValueKind};
use crate::completion_tree_doctor::DOCTOR_SPEC;
use crate::completion_tree_plugin::PLUGIN_SPEC;
use crate::completion_tree_remote::REMOTE_SPEC;
use crate::completion_tree_subagent::SUBAGENT_SPEC;
use crate::completion_tree_task::TASK_SPEC;

pub(crate) const HELP: Flag = Flag {
    names: &["--help", "-h"],
    kind: ValueKind::NoValue,
    values: &[],
};
pub(crate) const MODEL: Flag = Flag {
    names: &["--model"],
    kind: ValueKind::ModelValue,
    values: &[],
};
const PROFILE: Flag = Flag {
    names: &["--profile"],
    kind: ValueKind::StaticValue,
    values: &["economy", "balanced", "delivery"],
};
const PRESET: Flag = Flag {
    names: &["--preset"],
    kind: ValueKind::StaticValue,
    values: &["light", "balanced", "delivery"],
};
const COMPOSITION: Flag = Flag {
    names: &["--agent-composition"],
    kind: ValueKind::StaticValue,
    values: &["default", "builtin:general", "builtin:minimal"],
};
pub(crate) const EFFORT: Flag = Flag {
    names: &["--effort"],
    kind: ValueKind::StaticValue,
    values: &["auto", "low", "medium", "high", "max"],
};
const PERMISSION_MODE: Flag = Flag {
    names: &["--permission-mode"],
    kind: ValueKind::StaticValue,
    values: &[
        "manual",
        "ask",
        "auto",
        "acceptEdits",
        "dontAsk",
        "plan",
        "bypassPermissions",
        "read-only",
        "workspace-write",
        "danger-full-access",
    ],
};
pub(crate) const MAX_STEPS: Flag = Flag {
    names: &["--max-steps"],
    kind: ValueKind::StaticValue,
    values: &[],
};
const CONTINUE: Flag = Flag {
    names: &["--continue", "-c"],
    kind: ValueKind::NoValue,
    values: &[],
};
const COPY: Flag = Flag {
    names: &["--copy"],
    kind: ValueKind::NoValue,
    values: &[],
};
const DANGEROUS: Flag = Flag {
    names: &["--dangerously-skip-permissions", "--yolo"],
    kind: ValueKind::NoValue,
    values: &[],
};
pub(crate) const DIR: Flag = Flag {
    names: &["--dir"],
    kind: ValueKind::PathValue,
    values: &[],
};
const ADD_DIR: Flag = Flag {
    names: &["--add-dir"],
    kind: ValueKind::PathValue,
    values: &[],
};
const ALLOWED_TOOLS: Flag = Flag {
    names: &["--allowed-tools", "--allowedTools"],
    kind: ValueKind::StaticValue,
    values: &[],
};
const RESUME_ROOT: Flag = Flag {
    names: &["--resume", "-r"],
    kind: ValueKind::OptionalValue,
    values: &[],
};
const RESUME_RUN: Flag = Flag {
    names: &["--resume"],
    kind: ValueKind::SessionValue,
    values: &[],
};
pub(crate) const JSON: Flag = Flag {
    names: &["--json"],
    kind: ValueKind::NoValue,
    values: &[],
};

const ROOT_FLAGS: &[Flag] = &[
    MODEL,
    COMPOSITION,
    MAX_STEPS,
    Flag {
        names: &["--print", "-p"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    CONTINUE,
    RESUME_ROOT,
    COPY,
    DANGEROUS,
    PERMISSION_MODE,
    EFFORT,
    PRESET,
    DIR,
    ADD_DIR,
    ALLOWED_TOOLS,
    Flag {
        names: &["--acp"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    Flag {
        names: &["--version", "-v"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    HELP,
];

const RUN_FLAGS: &[Flag] = &[
    MODEL,
    PRESET,
    PROFILE,
    COMPOSITION,
    MAX_STEPS,
    Flag {
        names: &["--show-thinking"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    Flag {
        names: &["--debug"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    Flag {
        names: &["--metrics"],
        kind: ValueKind::PathValue,
        values: &[],
    },
    DIR,
    CONTINUE,
    RESUME_RUN,
    COPY,
    Flag {
        names: &["--takeover"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    EFFORT,
    PERMISSION_MODE,
    Flag {
        names: &["--auto", "-y"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    DANGEROUS,
    Flag {
        names: &["--print", "-p"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    Flag {
        names: &["--events-jsonl"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    Flag {
        names: &["--output-format"],
        kind: ValueKind::StaticValue,
        values: &["text", "json", "stream-json"],
    },
    ADD_DIR,
    ALLOWED_TOOLS,
    Flag {
        names: &["--ablate"],
        kind: ValueKind::StaticValue,
        values: &[
            "none",
            "all",
            "evidence",
            "planner",
            "subagent",
            "retrieval",
            "compaction",
            "upstream",
            "recall-search",
        ],
    },
    HELP,
];

const SERVE_FLAGS: &[Flag] = &[
    COMPOSITION,
    MODEL,
    PROFILE,
    Flag {
        names: &["--max-steps", "--addr"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    Flag {
        names: &["--resume"],
        kind: ValueKind::PathValue,
        values: &[],
    },
    Flag {
        names: &["--auth"],
        kind: ValueKind::StaticValue,
        values: &["none", "token", "password"],
    },
    Flag {
        names: &[
            "--token",
            "--password",
            "--password-file",
            "--port-file",
            "--token-file",
            "--pid-file",
        ],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    Flag {
        names: &["--hash-password", "--behind-proxy", "--open", "--no-open"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    HELP,
];

const TUI_FLAGS: &[Flag] = &[
    MODEL,
    PRESET,
    PERMISSION_MODE,
    EFFORT,
    COMPOSITION,
    DIR,
    CONTINUE,
    Flag {
        names: &["--resume", "-r"],
        kind: ValueKind::SessionValue,
        values: &[],
    },
    COPY,
    DANGEROUS,
    MAX_STEPS,
    ADD_DIR,
    ALLOWED_TOOLS,
    Flag {
        names: &["--inline"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    HELP,
];

const CONFIG_LOCAL: &[Flag] = &[
    Flag {
        names: &["--local"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    HELP,
];

const MCP_ADD_FLAGS: &[Flag] = &[
    Flag {
        names: &["--http", "--streamable-http", "--sse", "--env", "--header"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    HELP,
];
const MCP_BROWSE_FLAGS: &[Flag] = &[
    Flag {
        names: &["--limit"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    JSON,
    HELP,
];
const MCP_INSTALL_FLAGS: &[Flag] = &[
    Flag {
        names: &["--as"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    HELP,
];

const SESSIONS_DIR_FLAGS: &[Flag] = &[JSON, DIR, HELP];

const MACHINE_SESSION_FLAGS: &[Flag] = &[
    JSON,
    Flag {
        names: &["--dir", "--project-root"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    HELP,
];
const HOOK_FLAGS: &[Flag] = &[
    JSON,
    Flag {
        names: &["--dir", "--project-root", "--home-dir"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    HELP,
];

const ACP_FLAGS: &[Flag] = &[
    MODEL,
    PROFILE,
    PERMISSION_MODE,
    Flag {
        names: &["--planner"],
        kind: ValueKind::StaticValue,
        values: &["auto", "off"],
    },
    Flag {
        names: &["--sandbox-network"],
        kind: ValueKind::StaticValue,
        values: &["auto", "on", "off"],
    },
    Flag {
        names: &["--sandbox-bash"],
        kind: ValueKind::StaticValue,
        values: &["auto", "enforce"],
    },
    Flag {
        names: &["--workspace-only"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    HELP,
];

const REVIEW_FLAGS: &[Flag] = &[
    Flag {
        names: &["--base", "--commit", "--instructions"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    MODEL,
    HELP,
];

const UPGRADE_FLAGS: &[Flag] = &[
    Flag {
        names: &["--check", "--force"],
        kind: ValueKind::NoValue,
        values: &[],
    },
    Flag {
        names: &["--channel"],
        kind: ValueKind::StaticValue,
        values: &[],
    },
    HELP,
];

const ROOT_CHILDREN: &[Spec] = &[
    Spec {
        name: "run",
        aliases: &[],
        flags: RUN_FLAGS,
        children: &[],
    },
    Spec {
        name: "serve",
        aliases: &[],
        flags: SERVE_FLAGS,
        children: &[],
    },
    Spec {
        name: "tui",
        aliases: &["chat", "code"],
        flags: TUI_FLAGS,
        children: &[],
    },
    Spec {
        name: "web",
        aliases: &[],
        flags: SERVE_FLAGS,
        children: &[],
    },
    Spec {
        name: "setup",
        aliases: &[],
        flags: &[
            Flag {
                names: &["--local", "-l"],
                kind: ValueKind::NoValue,
                values: &[],
            },
            HELP,
        ],
        children: &[],
    },
    Spec {
        name: "config",
        aliases: &[],
        flags: &[HELP],
        children: &[
            Spec {
                name: "auto-plan",
                aliases: &[],
                flags: CONFIG_LOCAL,
                children: &[],
            },
            Spec {
                name: "reasoning-language",
                aliases: &[],
                flags: CONFIG_LOCAL,
                children: &[],
            },
            Spec {
                name: "compact-ratio",
                aliases: &[],
                flags: CONFIG_LOCAL,
                children: &[],
            },
            Spec {
                name: "currency",
                aliases: &[],
                flags: CONFIG_LOCAL,
                children: &[],
            },
            Spec {
                name: "telemetry",
                aliases: &[],
                flags: &[HELP],
                children: &[],
            },
        ],
    },
    Spec {
        name: "init",
        aliases: &[],
        flags: &[HELP],
        children: &[],
    },
    Spec {
        name: "login",
        aliases: &[],
        flags: &[HELP],
        children: &[],
    },
    Spec {
        name: "whoami",
        aliases: &[],
        flags: &[HELP],
        children: &[],
    },
    Spec {
        name: "logout",
        aliases: &[],
        flags: &[HELP],
        children: &[],
    },
    Spec {
        name: "acp",
        aliases: &[],
        flags: ACP_FLAGS,
        children: &[],
    },
    Spec {
        name: "mcp",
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
                name: "add",
                aliases: &[],
                flags: MCP_ADD_FLAGS,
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
                name: "retry",
                aliases: &["connect"],
                flags: &[HELP],
                children: &[],
            },
            Spec {
                name: "trust",
                aliases: &[],
                flags: &[HELP],
                children: &[],
            },
            Spec {
                name: "update",
                aliases: &[],
                flags: &[HELP],
                children: &[],
            },
            Spec {
                name: "import",
                aliases: &[],
                flags: &[HELP],
                children: &[],
            },
            Spec {
                name: "browse",
                aliases: &["search"],
                flags: MCP_BROWSE_FLAGS,
                children: &[],
            },
            Spec {
                name: "install",
                aliases: &[],
                flags: MCP_INSTALL_FLAGS,
                children: &[],
            },
            Spec {
                name: "remove",
                aliases: &["rm"],
                flags: &[HELP],
                children: &[],
            },
        ],
    },
    REMOTE_SPEC,
    PLUGIN_SPEC,
    SUBAGENT_SPEC,
    DOCTOR_SPEC,
    Spec {
        name: "sessions",
        aliases: &[],
        flags: &[HELP],
        children: &[
            Spec {
                name: "reindex",
                aliases: &[],
                flags: SESSIONS_DIR_FLAGS,
                children: &[],
            },
            Spec {
                name: "diagnose",
                aliases: &[],
                flags: SESSIONS_DIR_FLAGS,
                children: &[],
            },
            Spec {
                name: "cleanup",
                aliases: &[],
                flags: &[
                    Flag {
                        names: &["--json", "--apply"],
                        kind: ValueKind::NoValue,
                        values: &[],
                    },
                    DIR,
                    HELP,
                ],
                children: &[],
            },
        ],
    },
    Spec {
        name: "catalogs",
        aliases: &[],
        flags: &[HELP],
        children: &[Spec {
            name: "reindex",
            aliases: &[],
            flags: &[HELP],
            children: &[
                Spec {
                    name: "history",
                    aliases: &[],
                    flags: &[JSON, DIR, HELP],
                    children: &[],
                },
                Spec {
                    name: "usage",
                    aliases: &[],
                    flags: &[JSON, HELP],
                    children: &[],
                },
            ],
        }],
    },
    Spec {
        name: "report",
        aliases: &[],
        flags: &[HELP],
        children: &[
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
                name: "send",
                aliases: &[],
                flags: &[HELP],
                children: &[],
            },
            Spec {
                name: "delete",
                aliases: &[],
                flags: &[HELP],
                children: &[],
            },
        ],
    },
    Spec {
        name: "session",
        aliases: &[],
        flags: &[HELP],
        children: &[
            Spec {
                name: "list",
                aliases: &[],
                flags: MACHINE_SESSION_FLAGS,
                children: &[],
            },
            Spec {
                name: "show",
                aliases: &[],
                flags: MACHINE_SESSION_FLAGS,
                children: &[],
            },
            Spec {
                name: "status",
                aliases: &[],
                flags: MACHINE_SESSION_FLAGS,
                children: &[],
            },
            Spec {
                name: "recovery",
                aliases: &[],
                flags: MACHINE_SESSION_FLAGS,
                children: &[],
            },
        ],
    },
    Spec {
        name: "hook",
        aliases: &["hooks"],
        flags: &[HELP],
        children: &[
            Spec {
                name: "list",
                aliases: &[],
                flags: HOOK_FLAGS,
                children: &[],
            },
            Spec {
                name: "status",
                aliases: &[],
                flags: HOOK_FLAGS,
                children: &[],
            },
        ],
    },
    Spec {
        name: "trust",
        aliases: &[],
        flags: &[
            DIR,
            Flag {
                names: &["--yes", "-y", "--revoke"],
                kind: ValueKind::NoValue,
                values: &[],
            },
            HELP,
        ],
        children: &[],
    },
    TASK_SPEC,
    Spec {
        name: "review",
        aliases: &[],
        flags: REVIEW_FLAGS,
        children: &[],
    },
    Spec {
        name: "upgrade",
        aliases: &["update"],
        flags: UPGRADE_FLAGS,
        children: &[],
    },
    Spec {
        name: "completion",
        aliases: &[],
        flags: &[HELP],
        children: &[
            Spec {
                name: "bash",
                aliases: &[],
                flags: &[],
                children: &[],
            },
            Spec {
                name: "zsh",
                aliases: &[],
                flags: &[],
                children: &[],
            },
            Spec {
                name: "fish",
                aliases: &[],
                flags: &[],
                children: &[],
            },
        ],
    },
    Spec {
        name: "version",
        aliases: &[],
        flags: &[
            Flag {
                names: &["--verbose", "--json"],
                kind: ValueKind::NoValue,
                values: &[],
            },
            HELP,
        ],
        children: &[],
    },
    Spec {
        name: "docs-manifest",
        aliases: &[],
        flags: &[HELP],
        children: &[],
    },
    Spec {
        name: "help",
        aliases: &[],
        flags: &[HELP],
        children: &[],
    },
];

const ROOT: Spec = Spec {
    name: "reasonix",
    aliases: &[],
    flags: ROOT_FLAGS,
    children: ROOT_CHILDREN,
};

/// The frozen completion registry.
pub fn root_spec() -> &'static Spec {
    &ROOT
}
