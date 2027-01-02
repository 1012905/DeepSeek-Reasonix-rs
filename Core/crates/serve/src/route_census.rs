//! Route-family census: the production registration surface this build mounts
//! onto the router, grouped the same way the Go reference kernel splits its
//! registry (hub mux, per-runtime session mux, host-only mux).
//!
//! The Go oracle (`internal/frontend/serve/route_parity_test.go`) reads
//! `HandleFunc`/`Handle` literals out of the `.go` sources rather than a list
//! someone remembers to update. This module mirrors that: the census below is
//! checked against the route registration calls actually present in `src/`,
//! and each mounted family answers a wrong method with the typed 405 envelope
//! the loopback contract freezes.
//!
//! Families the kernel runtime slice has not landed yet are *not* registered
//! here: a shell route that answers an honest refusal would read in a diff
//! like a ported family. Their blockers live in the parity ledger.

/// One production registration: the family it belongs to, the accepted method
/// verbs, and the bare path (axum template syntax, matching the source).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CensusEntry {
    pub family: &'static str,
    pub methods: &'static [&'static str],
    pub path: &'static str,
}

/// Frozen production registrations, grouped by family.
///
/// Family names mirror the ledger rows: `hub` (hub mux), `tree` (sidebar
/// workspace/session tree), `sessions` (per-runtime session list), `events`
/// (SSE + replay), `memory` (the panel's verbs, suggestions, proactive
/// settings), `commands` (turn verbs), `status` (runtime snapshot),
/// `trust` (workspace trust),
/// `inbox` (the pending queue), `wirelog` (trajectory + extension surfaces).
pub(crate) static CENSUS: &[CensusEntry] = &[
    // hub mux (hub.go:542-550)
    CensusEntry {
        family: "hub",
        methods: &["GET", "POST"],
        path: "/runtimes",
    },
    CensusEntry {
        family: "hub",
        methods: &["POST"],
        path: "/runtimes/{id}/close",
    },
    CensusEntry {
        family: "hub",
        methods: &["GET"],
        path: "/device",
    },
    CensusEntry {
        family: "hub",
        methods: &["POST"],
        path: "/device/leave",
    },
    CensusEntry {
        family: "hub",
        methods: &["GET"],
        path: "/guard",
    },
    CensusEntry {
        family: "hub",
        methods: &["ANY"],
        path: "/rt/{id}/",
    },
    CensusEntry {
        family: "hub",
        methods: &["ANY"],
        path: "/rt/{id}/{*rest}",
    },
    CensusEntry {
        family: "hub",
        methods: &["GET", "POST"],
        path: "/provider-setup",
    },
    // ask.go: the operation-scoped question registry the shell reads.
    CensusEntry {
        family: "hub",
        methods: &["GET"],
        path: "/asks",
    },
    CensusEntry {
        family: "hub",
        methods: &["POST"],
        path: "/asks/{id}/answer",
    },
    // appearance.go: the window's scales and the wallpaper assets.
    CensusEntry {
        family: "hub",
        methods: &["GET", "POST"],
        path: "/appearance",
    },
    CensusEntry {
        family: "hub",
        methods: &["DELETE", "POST"],
        path: "/appearance/wallpaper",
    },
    CensusEntry {
        family: "hub",
        methods: &["POST"],
        path: "/appearance/wallpaper/scene",
    },
    CensusEntry {
        family: "hub",
        methods: &["GET"],
        path: "/appearance/wallpaper/{name}",
    },
    // themes.go: the pack list, activation, removal, and the two pack images.
    CensusEntry {
        family: "hub",
        methods: &["GET", "POST"],
        path: "/themes",
    },
    CensusEntry {
        family: "hub",
        methods: &["POST"],
        path: "/themes/import",
    },
    CensusEntry {
        family: "hub",
        methods: &["POST"],
        path: "/themes/folder",
    },
    CensusEntry {
        family: "hub",
        methods: &["DELETE"],
        path: "/themes/{pack}",
    },
    CensusEntry {
        family: "hub",
        methods: &["GET"],
        path: "/themes/{pack}/{asset}",
    },
    // The shell's log folder and the crash files inside it (studio_logs.go over
    // the host mux, hub.go:580).
    CensusEntry {
        family: "hub",
        methods: &["GET"],
        path: "/studio/logs",
    },
    // plugin packages: the registry, the dry-run plan, apply, the enabled
    // flip, removal, the export stub, and the reload a mutation's note names
    // (docs/PLUGIN_PACKAGES.md; routes.go:88).
    CensusEntry {
        family: "plugins",
        methods: &["GET"],
        path: "/plugins",
    },
    CensusEntry {
        family: "plugins",
        methods: &["POST"],
        path: "/plugins/plan",
    },
    CensusEntry {
        family: "plugins",
        methods: &["POST"],
        path: "/plugins/install",
    },
    CensusEntry {
        family: "plugins",
        methods: &["POST"],
        path: "/plugins/enabled",
    },
    CensusEntry {
        family: "plugins",
        methods: &["DELETE"],
        path: "/plugins/{name}",
    },
    CensusEntry {
        family: "plugins",
        methods: &["GET"],
        path: "/plugins/{name}/export",
    },
    CensusEntry {
        family: "plugins",
        methods: &["POST"],
        path: "/extensions/reload",
    },
    // The community registry's browse pair (market.go:31-32, mounted beside the
    // extension families at routes.go:33): the listing and one package's detail.
    CensusEntry {
        family: "market",
        methods: &["GET"],
        path: "/market/packages",
    },
    CensusEntry {
        family: "market",
        methods: &["GET"],
        path: "/market/packages/{handle}/{name}",
    },
    // model sources: catalog, list, save, probe (providers.go:42-44, 47-48)
    CensusEntry {
        family: "providers",
        methods: &["GET", "POST"],
        path: "/providers",
    },
    CensusEntry {
        family: "providers",
        methods: &["GET"],
        path: "/providers/protocols",
    },
    CensusEntry {
        family: "providers",
        methods: &["POST"],
        path: "/providers/probe",
    },
    // machine settings: the face the window's settings port falls back to on a
    // cold start, and the machine routes it answers (hub_settings.go).
    CensusEntry {
        family: "machine",
        methods: &["ANY"],
        path: "/host/settings/{*rest}",
    },
    CensusEntry {
        family: "machine",
        methods: &["GET", "POST"],
        path: "/welcome",
    },
    CensusEntry {
        family: "machine",
        methods: &["GET"],
        path: "/models",
    },
    CensusEntry {
        family: "machine",
        methods: &["POST"],
        path: "/model",
    },
    CensusEntry {
        family: "machine",
        methods: &["POST"],
        path: "/default-model",
    },
    CensusEntry {
        family: "machine",
        methods: &["GET"],
        path: "/config-import/sources",
    },
    CensusEntry {
        family: "machine",
        methods: &["POST"],
        path: "/config-import/plan",
    },
    CensusEntry {
        family: "machine",
        methods: &["POST"],
        path: "/config-import/run",
    },
    // boundary.go: the settings panes that write one user-file key each. Go
    // registers them on the runtime mux; they read and write only the user
    // config, so this build answers them with no runtime open.
    CensusEntry {
        family: "boundary",
        methods: &["GET", "POST"],
        path: "/plan-approval",
    },
    CensusEntry {
        family: "boundary",
        methods: &["GET", "POST"],
        path: "/default-mode",
    },
    CensusEntry {
        family: "boundary",
        methods: &["GET", "POST"],
        path: "/subagent-claims",
    },
    CensusEntry {
        family: "boundary",
        methods: &["GET", "POST"],
        path: "/write-lease",
    },
    // The three display panes (changed_files_settings.go, fold_work_settings.go,
    // turn_narration_settings.go): one user-file drawing key each, no grant.
    CensusEntry {
        family: "boundary",
        methods: &["GET", "POST"],
        path: "/changed-files-settings",
    },
    CensusEntry {
        family: "boundary",
        methods: &["GET", "POST"],
        path: "/fold-work-settings",
    },
    CensusEntry {
        family: "boundary",
        methods: &["GET", "POST"],
        path: "/turn-narration-settings",
    },
    // The two `[tools]` switches (boundary.go:25-28, present_files_settings.go):
    // each writes one user-file key, and both ride the provider-edit grant.
    CensusEntry {
        family: "boundary",
        methods: &["GET", "POST"],
        path: "/browser-tools",
    },
    CensusEntry {
        family: "boundary",
        methods: &["GET", "POST"],
        path: "/present-files",
    },
    // frontend/serve/shell.go:10-11: the same one-user-file write shape, gated on the same
    // surface, with a read that stays open.
    CensusEntry {
        family: "boundary",
        methods: &["GET", "POST"],
        path: "/shell",
    },
    // boundary.go:23-24: the jail pane. The write rides the provider-edit
    // grant; the read answers what this host can confine, ungated.
    CensusEntry {
        family: "boundary",
        methods: &["GET", "POST"],
        path: "/sandbox",
    },
    // peers.go:32-33: the messaging pane, mounted with the other user-file panes
    // because the write shape is theirs — one machine file, not this runtime's
    // spool. The two spool verbs below are the runtime's, which is why they are a
    // family of their own.
    CensusEntry {
        family: "boundary",
        methods: &["GET", "POST"],
        path: "/peers/settings",
    },
    // peers.go:29-30: the panel's list and its send, both answered by the peer
    // directory this runtime's open bound (`peers_routes`). The held card
    // (`peers.go:31`) is not here because no approval has a queue to enter yet.
    CensusEntry {
        family: "peers",
        methods: &["GET"],
        path: "/peers",
    },
    CensusEntry {
        family: "peers",
        methods: &["POST"],
        path: "/peers/send",
    },
    // processes.go:11-14 with subagents.go:18-21: Go registers the three as one
    // `registerRunningWorkRoutes` group on the runtime mux, and they read the two
    // owners that runtime bound — its job table and its live-run registry.
    CensusEntry {
        family: "running_work",
        methods: &["GET"],
        path: "/processes",
    },
    CensusEntry {
        family: "running_work",
        methods: &["GET"],
        path: "/subagents",
    },
    CensusEntry {
        family: "running_work",
        methods: &["GET"],
        path: "/subagents/{run}/transcript",
    },
    // mcp.go: the server directory and the settings verbs the card drives.
    CensusEntry {
        family: "mcp",
        methods: &["GET"],
        path: "/mcp",
    },
    CensusEntry {
        family: "mcp",
        methods: &["POST"],
        path: "/mcp/parse",
    },
    CensusEntry {
        family: "mcp",
        methods: &["POST"],
        path: "/mcp/install",
    },
    CensusEntry {
        family: "mcp",
        methods: &["POST"],
        path: "/mcp/remove",
    },
    CensusEntry {
        family: "mcp",
        methods: &["POST"],
        path: "/mcp/reconnect",
    },
    CensusEntry {
        family: "mcp",
        methods: &["POST"],
        path: "/mcp/signin",
    },
    CensusEntry {
        family: "mcp",
        methods: &["POST"],
        path: "/mcp/upgrade",
    },
    CensusEntry {
        family: "mcp",
        methods: &["POST"],
        path: "/mcp/trust",
    },
    CensusEntry {
        family: "mcp",
        methods: &["POST"],
        path: "/mcp/enabled",
    },
    CensusEntry {
        family: "mcp",
        methods: &["POST"],
        path: "/mcp/load",
    },
    CensusEntry {
        family: "mcp",
        methods: &["POST"],
        path: "/mcp/follow",
    },
    CensusEntry {
        family: "mcp",
        methods: &["GET"],
        path: "/capability-scope",
    },
    // catalog.go:106 and :192 and serve/skill_remove.go:14, registered at
    // routes.go:100-103 — the update pair rides the same family.
    CensusEntry {
        family: "skills",
        methods: &["GET"],
        path: "/skills",
    },
    CensusEntry {
        family: "skills",
        methods: &["POST"],
        path: "/skills/enabled",
    },
    CensusEntry {
        family: "skills",
        methods: &["POST"],
        path: "/skills/remove",
    },
    CensusEntry {
        family: "skills",
        methods: &["POST"],
        path: "/skills/{name}/update/plan",
    },
    CensusEntry {
        family: "skills",
        methods: &["POST"],
        path: "/skills/{name}/update/apply",
    },
    // terminals.go: the person's own shells over the platform PTY seam, the
    // pane-mux family Go registers through `registerWorkbenchRoutes`
    // (routes.go:26). The stream joins with its slice.
    CensusEntry {
        family: "terminals",
        methods: &["GET", "POST"],
        path: "/terminals",
    },
    CensusEntry {
        family: "terminals",
        methods: &["GET"],
        path: "/terminals/shells",
    },
    CensusEntry {
        family: "terminals",
        methods: &["DELETE"],
        path: "/terminals/{terminal}",
    },
    CensusEntry {
        family: "terminals",
        methods: &["POST"],
        path: "/terminals/{terminal}/restart",
    },
    CensusEntry {
        family: "terminals",
        methods: &["POST"],
        path: "/terminals/{terminal}/resize",
    },
    CensusEntry {
        family: "terminals",
        methods: &["POST"],
        path: "/terminals/{terminal}/input",
    },
    CensusEntry {
        family: "terminals",
        methods: &["GET"],
        path: "/terminals/{terminal}/stream",
    },
    // browser_close.go:34-37: the pane's tabs and the agent's are one list, so
    // the family rides the runtime mux beside the terminals (`host_routes.go`
    // grants no host-only path here).
    CensusEntry {
        family: "browser",
        methods: &["GET"],
        path: "/browser/tabs",
    },
    CensusEntry {
        family: "browser",
        methods: &["POST"],
        path: "/browser/open",
    },
    CensusEntry {
        family: "browser",
        methods: &["POST"],
        path: "/browser/close",
    },
    CensusEntry {
        family: "providers",
        methods: &["GET"],
        path: "/providers/presets",
    },
    CensusEntry {
        family: "providers",
        methods: &["POST"],
        path: "/providers/presets/install",
    },
    CensusEntry {
        family: "providers",
        methods: &["POST"],
        path: "/providers/edit",
    },
    CensusEntry {
        family: "providers",
        methods: &["POST"],
        path: "/providers/remove",
    },
    CensusEntry {
        family: "providers",
        methods: &["POST"],
        path: "/providers/display-name",
    },
    CensusEntry {
        family: "providers",
        methods: &["POST"],
        path: "/providers/check",
    },
    CensusEntry {
        family: "providers",
        methods: &["POST"],
        path: "/providers/check/model",
    },
    CensusEntry {
        family: "providers",
        methods: &["POST"],
        path: "/providers/health",
    },
    CensusEntry {
        family: "providers",
        methods: &["GET", "POST"],
        path: "/providers/health/settings",
    },
    // tree (hub_tree.go:30, 34-36)
    CensusEntry {
        family: "tree",
        methods: &["GET"],
        path: "/tree",
    },
    CensusEntry {
        family: "tree",
        methods: &["POST"],
        path: "/tree/workspaces",
    },
    CensusEntry {
        family: "tree",
        methods: &["POST"],
        path: "/tree/workspaces/remove",
    },
    CensusEntry {
        family: "tree",
        methods: &["POST"],
        path: "/tree/workspaces/move",
    },
    CensusEntry {
        family: "tree",
        methods: &["POST"],
        path: "/tree/sessions/pin",
    },
    CensusEntry {
        family: "tree",
        methods: &["POST"],
        path: "/tree/sessions/viewed",
    },
    CensusEntry {
        family: "tree",
        methods: &["POST"],
        path: "/tree/sessions/archive",
    },
    CensusEntry {
        family: "tree",
        methods: &["POST"],
        path: "/tree/sessions/remove",
    },
    CensusEntry {
        family: "tree",
        methods: &["POST"],
        path: "/tree/sessions/move",
    },
    CensusEntry {
        family: "tree",
        methods: &["POST"],
        path: "/tree/sessions/move-to",
    },
    CensusEntry {
        family: "tree",
        methods: &["POST"],
        path: "/tree/sessions/rename",
    },
    CensusEntry {
        family: "tree",
        methods: &["POST"],
        path: "/tree/sessions/auto-name",
    },
    CensusEntry {
        family: "tree",
        methods: &["GET"],
        path: "/tree/events",
    },
    CensusEntry {
        family: "tree",
        methods: &["POST"],
        path: "/tree/sessions/pins",
    },
    CensusEntry {
        family: "tree",
        methods: &["POST"],
        path: "/tree/sessions/export",
    },
    CensusEntry {
        family: "tree",
        methods: &["POST"],
        path: "/tree/sessions/import-legacy",
    },
    CensusEntry {
        family: "tree",
        methods: &["POST"],
        path: "/tree/sessions/import-native",
    },
    // per-runtime session list (sessions_list.go), the runtime-side viewed
    // mark (session_viewed.go:7), the named erase (routes.go:128)
    CensusEntry {
        family: "sessions",
        methods: &["GET"],
        path: "/sessions",
    },
    CensusEntry {
        family: "sessions",
        methods: &["POST"],
        path: "/sessions/viewed",
    },
    CensusEntry {
        family: "sessions",
        methods: &["POST"],
        path: "/delete-session",
    },
    // hook settings (hooks.go): catalog, per-scope save, real dry run
    CensusEntry {
        family: "hooks",
        methods: &["GET", "POST"],
        path: "/hooks",
    },
    CensusEntry {
        family: "hooks",
        methods: &["POST"],
        path: "/hooks/dry-run",
    },
    // per-runtime workspace trust (routes.go:75 `s.workspaceTrust`; the GET
    // side is this build's addition, recorded in contract §8)
    CensusEntry {
        family: "trust",
        methods: &["GET", "POST"],
        path: "/workspace-trust",
    },
    // per-runtime workspace folders (workspace_roots.go:16 GET, :96 POST, the
    // remove at :74): the GET and the widening POST share one registration,
    // so the family counts two for three handlers.
    CensusEntry {
        family: "roots",
        methods: &["GET", "POST"],
        path: "/workspace/roots",
    },
    CensusEntry {
        family: "roots",
        methods: &["POST"],
        path: "/workspace/roots/remove",
    },
    // the approval boundary (boundary.go:16-19 on the runtime mux): the read and
    // the grant-gated save share one registration, and each revoke is its own
    // path — the session grant's and the remembered record's.
    CensusEntry {
        family: "permissions",
        methods: &["GET", "POST"],
        path: "/permissions",
    },
    CensusEntry {
        family: "permissions",
        methods: &["POST"],
        path: "/permissions/revoke",
    },
    CensusEntry {
        family: "permissions",
        methods: &["POST"],
        path: "/permissions/remembered/revoke",
    },
    // the role table (roles.go:47-52): the read and the assignment are one
    // registration, the override list and its clear are each their own.
    CensusEntry {
        family: "roles",
        methods: &["GET", "POST"],
        path: "/roles",
    },
    CensusEntry {
        family: "roles",
        methods: &["GET"],
        path: "/roles/overrides",
    },
    CensusEntry {
        family: "roles",
        methods: &["POST"],
        path: "/roles/overrides/clear",
    },
    // the background-job panel (jobs.go:9-10): one verb per path, both scoped to
    // this runtime's table.
    CensusEntry {
        family: "jobs",
        methods: &["POST"],
        path: "/jobs/{job}/cancel",
    },
    CensusEntry {
        family: "jobs",
        methods: &["GET"],
        path: "/jobs/{job}/output",
    },
    // the workspace file surface (routes.go:111 `s.workspaces`, :117-121 the
    // file reads, the preview pair, the image; `workspaceFileWrite` is the PUT
    // on the same path as the read, so one registration carries two verbs).
    CensusEntry {
        family: "workspace",
        methods: &["GET"],
        path: "/workspaces",
    },
    CensusEntry {
        family: "workspace",
        methods: &["GET"],
        path: "/workspace/files",
    },
    CensusEntry {
        family: "workspace",
        methods: &["GET", "PUT"],
        path: "/workspace/file",
    },
    CensusEntry {
        family: "workspace",
        methods: &["GET"],
        path: "/workspace/preview/info",
    },
    CensusEntry {
        family: "workspace",
        methods: &["GET"],
        path: "/workspace/preview/content",
    },
    CensusEntry {
        family: "workspace",
        methods: &["GET"],
        path: "/workspace/image",
    },
    // editor.go:27 and open_document.go:37 (routes.go:122-123): the window's own
    // desktop pair, both mounted on the pane mux because they act on the folder
    // that pane opened.
    CensusEntry {
        family: "workspace",
        methods: &["POST"],
        path: "/workspace/editor",
    },
    CensusEntry {
        family: "workspace",
        methods: &["POST"],
        path: "/workspace/open-document",
    },
    CensusEntry {
        family: "workspace",
        methods: &["POST"],
        path: "/workspace",
    },
    // the worktree machine (routes.go:113-115 the preparation trio, commit.go:25
    // the branch list): the out-of-band attempt owns its id, so the read and the
    // cancel are separate registrations sharing one reconcile path.
    CensusEntry {
        family: "worktree",
        methods: &["GET"],
        path: "/workspace/worktree-sources",
    },
    CensusEntry {
        family: "worktree",
        methods: &["POST"],
        path: "/workspace/prepare",
    },
    CensusEntry {
        family: "worktree",
        methods: &["GET"],
        path: "/workspace/prepare/{operation}",
    },
    CensusEntry {
        family: "worktree",
        methods: &["POST"],
        path: "/workspace/prepare/{operation}/cancel",
    },
    // the workspace git surface (commit.go:15-30 `registerGitRoutes`): the tree's
    // difference and one path's diff, the branch list and the identity, the two
    // reads of one commit, and the seven writes and listing reads bundle 1 mounts.
    CensusEntry {
        family: "git",
        methods: &["GET"],
        path: "/changes",
    },
    CensusEntry {
        family: "git",
        methods: &["GET"],
        path: "/changes/diff",
    },
    CensusEntry {
        family: "git",
        methods: &["GET"],
        path: "/git/commit",
    },
    CensusEntry {
        family: "git",
        methods: &["GET"],
        path: "/git/commit/diff",
    },
    CensusEntry {
        family: "git",
        methods: &["GET"],
        path: "/workspace/git",
    },
    CensusEntry {
        family: "git",
        methods: &["GET"],
        path: "/workspace/branches",
    },
    CensusEntry {
        family: "git",
        methods: &["POST"],
        path: "/changes/stage",
    },
    CensusEntry {
        family: "git",
        methods: &["POST"],
        path: "/changes/discard",
    },
    CensusEntry {
        family: "git",
        methods: &["GET", "POST"],
        path: "/git/push",
    },
    CensusEntry {
        family: "git",
        methods: &["GET"],
        path: "/git/repos",
    },
    CensusEntry {
        family: "git",
        methods: &["GET"],
        path: "/workspace/git/log",
    },
    CensusEntry {
        family: "git",
        methods: &["POST"],
        path: "/workspace/branch/switch",
    },
    CensusEntry {
        family: "git",
        methods: &["POST"],
        path: "/commit/propose",
    },
    // Go `commit.go:28`; `host_routes.go` names no `/commit`, so it stays ungated.
    CensusEntry {
        family: "git",
        methods: &["POST"],
        path: "/commit",
    },
    // the pending queue (inbox.go:13-24): the manifest, the two intents that
    // admit a line, and the verbs that edit, move, re-read or take one back.
    CensusEntry {
        family: "inbox",
        methods: &["GET"],
        path: "/inbox",
    },
    CensusEntry {
        family: "inbox",
        methods: &["POST"],
        path: "/inbox/items",
    },
    CensusEntry {
        family: "inbox",
        methods: &["GET", "PATCH", "DELETE"],
        path: "/inbox/items/{item}",
    },
    CensusEntry {
        family: "inbox",
        methods: &["POST"],
        path: "/inbox/move",
    },
    CensusEntry {
        family: "inbox",
        methods: &["POST"],
        path: "/inbox/items/{item}/retry",
    },
    CensusEntry {
        family: "inbox",
        methods: &["POST"],
        path: "/inbox/items/{item}/refresh",
    },
    CensusEntry {
        family: "inbox",
        methods: &["POST"],
        path: "/inbox/pause",
    },
    CensusEntry {
        family: "inbox",
        methods: &["POST"],
        path: "/inbox/resume",
    },
    // history read routes (history.go, history_page.go)
    CensusEntry {
        family: "history",
        methods: &["GET"],
        path: "/history",
    },
    CensusEntry {
        family: "history",
        methods: &["GET"],
        path: "/history/page",
    },
    CensusEntry {
        family: "history",
        methods: &["GET"],
        path: "/history/tool/{call}",
    },
    // the hub mux's cross-workspace search (hub_tree.go:31, history_search.go)
    CensusEntry {
        family: "history",
        methods: &["GET"],
        path: "/history/search",
    },
    // event stream + replay (routes.go:47, 50)
    CensusEntry {
        family: "events",
        methods: &["GET"],
        path: "/events",
    },
    CensusEntry {
        family: "events",
        methods: &["GET"],
        path: "/events/replay",
    },
    // the memory panel's verbs (memory.go)
    CensusEntry {
        family: "memory",
        methods: &["GET"],
        path: "/memory",
    },
    CensusEntry {
        family: "memory",
        methods: &["POST"],
        path: "/memory/save",
    },
    CensusEntry {
        family: "memory",
        methods: &["POST"],
        path: "/memory/forget",
    },
    CensusEntry {
        family: "memory",
        methods: &["POST"],
        path: "/memory/confirm",
    },
    CensusEntry {
        family: "memory",
        methods: &["GET"],
        path: "/memory/revisions",
    },
    CensusEntry {
        family: "memory",
        methods: &["POST"],
        path: "/memory/restore",
    },
    // memory suggestions + proactive settings (memory_suggest.go)
    CensusEntry {
        family: "memory",
        methods: &["GET"],
        path: "/memory/suggestions",
    },
    CensusEntry {
        family: "memory",
        methods: &["POST"],
        path: "/memory/suggestions/accept",
    },
    CensusEntry {
        family: "memory",
        methods: &["POST"],
        path: "/memory/suggestions/dismiss",
    },
    CensusEntry {
        family: "memory",
        methods: &["GET", "POST"],
        path: "/memory/proactive",
    },
    // turn command verbs (routes.go:29, 46-47, 63, 65-66, 71-72, 82)
    CensusEntry {
        family: "commands",
        methods: &["POST"],
        path: "/submit",
    },
    CensusEntry {
        family: "commands",
        methods: &["POST"],
        path: "/cancel",
    },
    CensusEntry {
        family: "commands",
        methods: &["POST"],
        path: "/new",
    },
    CensusEntry {
        family: "commands",
        methods: &["POST"],
        path: "/approve",
    },
    CensusEntry {
        family: "commands",
        methods: &["POST"],
        path: "/answer",
    },
    // routes.go:78: the goal pane's set/clear write (serve.go:633).
    CensusEntry {
        family: "commands",
        methods: &["POST"],
        path: "/goal",
    },
    CensusEntry {
        family: "commands",
        methods: &["POST"],
        path: "/rewind/commit",
    },
    // routes.go:69-70 registers both verbs on one path
    CensusEntry {
        family: "commands",
        methods: &["GET", "POST"],
        path: "/rewind/undo",
    },
    CensusEntry {
        family: "commands",
        methods: &["POST"],
        path: "/rewind/prepare",
    },
    CensusEntry {
        family: "commands",
        methods: &["POST"],
        path: "/rewind/file/prepare",
    },
    CensusEntry {
        family: "commands",
        methods: &["POST"],
        path: "/rewind/file/commit",
    },
    CensusEntry {
        family: "commands",
        methods: &["POST"],
        path: "/resume",
    },
    CensusEntry {
        family: "commands",
        methods: &["POST"],
        path: "/branch/at",
    },
    CensusEntry {
        family: "commands",
        methods: &["POST"],
        path: "/session/tail",
    },
    // running tool-call stop (tool_calls.go:6)
    CensusEntry {
        family: "tool_calls",
        methods: &["POST"],
        path: "/tool-calls/{call}/cancel",
    },
    // runtime status snapshot (routes.go:89)
    CensusEntry {
        family: "status",
        methods: &["GET"],
        path: "/status",
    },
    // runtime read models: todos, wallet balance, context window (routes.go:82-90)
    CensusEntry {
        family: "readmodels",
        methods: &["GET"],
        path: "/todos",
    },
    CensusEntry {
        family: "readmodels",
        methods: &["GET"],
        path: "/balance",
    },
    CensusEntry {
        family: "readmodels",
        methods: &["GET"],
        path: "/context",
    },
    CensusEntry {
        family: "readmodels",
        methods: &["POST"],
        path: "/context/window",
    },
    CensusEntry {
        family: "readmodels",
        methods: &["GET"],
        path: "/compaction",
    },
    // execution-graph bootstrap (executiongraph.go:24)
    CensusEntry {
        family: "readmodels",
        methods: &["GET"],
        path: "/execution-graph",
    },
    // the rewind picker's list (routes.go:86, serve.go:670)
    CensusEntry {
        family: "readmodels",
        methods: &["GET"],
        path: "/checkpoints",
    },
    // host adjudications (adjudications.go:42)
    CensusEntry {
        family: "readmodels",
        methods: &["GET"],
        path: "/adjudications",
    },
    // the pinned-currency pane (display_currency_settings.go:12-13)
    CensusEntry {
        family: "readmodels",
        methods: &["GET", "POST"],
        path: "/display-currency",
    },
    // the network pane (hub_settings.go:31-33, network.go:14,:19,:37): the read
    // and the save of the proxy settings, and the live probe the netclient
    // machine answers.
    CensusEntry {
        family: "network",
        methods: &["GET", "POST"],
        path: "/network",
    },
    CensusEntry {
        family: "network",
        methods: &["POST"],
        path: "/network/diagnose",
    },
    // usage: what this machine spent (hub_settings.go:7-8)
    CensusEntry {
        family: "usage",
        methods: &["GET"],
        path: "/usage",
    },
    CensusEntry {
        family: "usage",
        methods: &["GET"],
        path: "/usage/upload",
    },
    // storage.go: what this machine keeps on disk, what a move would cost, and
    // starting one (registered at hub_settings.go:11).
    CensusEntry {
        family: "storage",
        methods: &["GET"],
        path: "/storage",
    },
    CensusEntry {
        family: "storage",
        methods: &["POST"],
        path: "/storage/plan",
    },
    CensusEntry {
        family: "storage",
        methods: &["POST"],
        path: "/storage/move",
    },
    // feedback.go:61-76: the family the Studio shell drives. Go registers nine more
    // arms of it (the display name, the four link verbs, the four board arms) that
    // this build leaves unmounted; HOST-099 carries which slice owns them.
    CensusEntry {
        family: "feedback",
        methods: &["GET"],
        path: "/feedback/env",
    },
    CensusEntry {
        family: "feedback",
        methods: &["GET"],
        path: "/feedback/mine",
    },
    CensusEntry {
        family: "feedback",
        methods: &["POST"],
        path: "/feedback",
    },
    CensusEntry {
        family: "feedback",
        methods: &["POST"],
        path: "/feedback/{receipt}/reply",
    },
    CensusEntry {
        family: "feedback",
        methods: &["POST"],
        path: "/feedback/{receipt}/seen",
    },
    CensusEntry {
        family: "feedback",
        methods: &["POST"],
        path: "/feedback/promotion/ack",
    },
    CensusEntry {
        family: "feedback",
        methods: &["POST"],
        path: "/feedback/{receipt}/withdraw",
    },
    // the backup-file catalog (hub_settings.go:18, backup_file.go:46): the one
    // arm of the family with a producer. The export, preview and apply arms
    // stay unmounted because this kernel has no collector, planner or item
    // writer behind them.
    CensusEntry {
        family: "backups",
        methods: &["GET"],
        path: "/backups/file",
    },
    // the preset family (agent_presets.go:19-49, :48, :170-179): the three reads
    // Go registers on the host mux plus the default write, which rides the
    // provider-edit grant row. Go's remaining mutation verbs and the
    // `/agent-composition` pair stay unmounted with this build, so a write to a
    // mounted path answers the typed 405 and an unmounted path falls to the
    // hub's default; HOST-078 carries the read split, HOST-113 the write.
    CensusEntry {
        family: "presets",
        methods: &["GET"],
        path: "/agent-presets",
    },
    CensusEntry {
        family: "presets",
        methods: &["POST"],
        path: "/agent-presets/default",
    },
    CensusEntry {
        family: "presets",
        methods: &["GET"],
        path: "/agent-presets/{id}",
    },
    CensusEntry {
        family: "presets",
        methods: &["GET"],
        path: "/agent-presets/{id}/export",
    },
    // the remote family (hub.go:560-572, remote_session_flags.go:9-12): every
    // verb answers Go's unconfigured-arm refusal, because no remote manager is
    // wired here. `GET /remotes/wsl` rides that same answer — this build resolves
    // no `wsl.exe`, so it cannot report what a machine has installed. Only
    // `GET /remotes/{host}/tree` stays unmounted; the ledger row carries why.
    CensusEntry {
        family: "remote",
        methods: &["GET", "POST"],
        path: "/remotes",
    },
    CensusEntry {
        family: "remote",
        methods: &["GET"],
        path: "/remotes/candidates",
    },
    CensusEntry {
        family: "remote",
        methods: &["GET"],
        path: "/remotes/wsl",
    },
    CensusEntry {
        family: "remote",
        methods: &["GET"],
        path: "/remotes/{host}/dirs",
    },
    CensusEntry {
        family: "remote",
        methods: &["GET"],
        path: "/remotes/{host}/probe",
    },
    CensusEntry {
        family: "remote",
        methods: &["POST"],
        path: "/remotes/{host}/workspaces",
    },
    CensusEntry {
        family: "remote",
        methods: &["POST"],
        path: "/remotes/{host}/workspaces/remove",
    },
    CensusEntry {
        family: "remote",
        methods: &["POST"],
        path: "/remotes/{host}/place",
    },
    CensusEntry {
        family: "remote",
        methods: &["POST"],
        path: "/remotes/{host}/sessions/archive",
    },
    CensusEntry {
        family: "remote",
        methods: &["POST"],
        path: "/remotes/{host}/sessions/pin",
    },
    CensusEntry {
        family: "remote",
        methods: &["POST"],
        path: "/remotes/{host}/sessions/remove",
    },
    CensusEntry {
        family: "remote",
        methods: &["POST"],
        path: "/remotes/{host}/sessions/viewed",
    },
    CensusEntry {
        family: "remote",
        methods: &["POST"],
        path: "/remotes/remove",
    },
    CensusEntry {
        family: "remote",
        methods: &["POST"],
        path: "/remotes/open",
    },
    // share: the window's phone door (Go `registerShareRoutes`), mounted only
    // behind a share; `/share/remember` carries Go's read and write at one path.
    CensusEntry {
        family: "share",
        methods: &["GET"],
        path: "/share",
    },
    CensusEntry {
        family: "share",
        methods: &["POST"],
        path: "/share/open",
    },
    CensusEntry {
        family: "share",
        methods: &["POST"],
        path: "/share/close",
    },
    CensusEntry {
        family: "share",
        methods: &["GET", "POST"],
        path: "/share/remember",
    },
    CensusEntry {
        family: "share",
        methods: &["POST"],
        path: "/share/port",
    },
    CensusEntry {
        family: "share",
        methods: &["POST"],
        path: "/share/offer",
    },
    CensusEntry {
        family: "share",
        methods: &["POST"],
        path: "/share/revoke",
    },
    // wire log: trajectory replay + extension surfaces
    CensusEntry {
        family: "wirelog",
        methods: &["GET"],
        path: "/trajectory",
    },
    CensusEntry {
        family: "wirelog",
        methods: &["GET"],
        path: "/extensions/surfaces",
    },
    // desktop auto-update: version hub, release notes, the held release,
    // install/cancel/restart/health
    CensusEntry {
        family: "update",
        methods: &["GET"],
        path: "/studio/versions",
    },
    CensusEntry {
        family: "update",
        methods: &["GET"],
        path: "/studio/versions/{version}/notes",
    },
    CensusEntry {
        family: "update",
        methods: &["POST"],
        path: "/studio/pin",
    },
    CensusEntry {
        family: "update",
        methods: &["GET", "POST"],
        path: "/studio/update-mode",
    },
    CensusEntry {
        family: "update",
        methods: &["GET", "POST"],
        path: "/update/install",
    },
    CensusEntry {
        family: "update",
        methods: &["POST"],
        path: "/update/cancel",
    },
    CensusEntry {
        family: "update",
        methods: &["POST"],
        path: "/update/restart",
    },
    CensusEntry {
        family: "update",
        methods: &["POST"],
        path: "/update/health",
    },
    CensusEntry {
        family: "auto_archive",
        methods: &["GET", "POST"],
        path: "/auto-archive",
    },
    CensusEntry {
        family: "settings",
        methods: &["GET", "POST"],
        path: "/persona",
    },
    CensusEntry {
        family: "settings",
        methods: &["GET", "POST"],
        path: "/ask-timeout",
    },
    CensusEntry {
        family: "settings",
        methods: &["GET", "POST"],
        path: "/session-ref-settings",
    },
    CensusEntry {
        family: "settings",
        methods: &["GET", "POST"],
        path: "/progress-watch",
    },
    CensusEntry {
        family: "settings",
        methods: &["GET", "POST"],
        path: "/feedback-level-notices",
    },
    CensusEntry {
        family: "settings",
        methods: &["GET"],
        path: "/settings-changed",
    },
    CensusEntry {
        family: "settings",
        methods: &["GET"],
        path: "/tools",
    },
    CensusEntry {
        family: "settings",
        methods: &["POST"],
        path: "/tools/disabled",
    },
    CensusEntry {
        family: "settings",
        methods: &["GET"],
        path: "/config/problem",
    },
    CensusEntry {
        family: "settings",
        methods: &["POST"],
        path: "/config/repair",
    },
    CensusEntry {
        family: "settings",
        methods: &["POST"],
        path: "/tool-approval-mode",
    },
    CensusEntry {
        family: "settings",
        methods: &["POST"],
        path: "/plan",
    },
    CensusEntry {
        family: "settings",
        methods: &["POST"],
        path: "/preset",
    },
    CensusEntry {
        family: "settings",
        methods: &["POST"],
        path: "/effort",
    },
    // The window/desktop config panes (tray.go:160, notifications.go:42,
    // observability.go:10, mods.go:24, surfaces.go:21-22): tray +
    // notifications ride the hub's host mux, observability, mods and the
    // surface slots the per-Server runtime mux.
    CensusEntry {
        family: "window",
        methods: &["GET", "PUT"],
        path: "/tray/prefs",
    },
    CensusEntry {
        family: "window",
        methods: &["GET", "PUT"],
        path: "/notifications",
    },
    CensusEntry {
        family: "window",
        methods: &["GET", "POST"],
        path: "/observability",
    },
    CensusEntry {
        family: "window",
        methods: &["GET", "POST"],
        path: "/mods/settings",
    },
    CensusEntry {
        family: "window",
        methods: &["GET", "POST"],
        path: "/surfaces",
    },
    // hub.go:557-558, hub_picker.go: the window's own machine behind the page.
    CensusEntry {
        family: "window",
        methods: &["GET"],
        path: "/host/capabilities",
    },
    CensusEntry {
        family: "window",
        methods: &["POST"],
        path: "/host/pick-folder",
    },
    // web_access_settings.go:14-16, which rides the machine-settings mux.
    CensusEntry {
        family: "machine",
        methods: &["GET", "POST"],
        path: "/web-access-settings",
    },
    // web_access_settings.go:15: the live probe the same pane drives.
    CensusEntry {
        family: "machine",
        methods: &["POST"],
        path: "/web-access-settings/probe",
    },
    // per-runtime schedules board (schedules.go:14-23, mounted per-runtime at
    // routes.go:62): ten registrations over nine templates, the board and the
    // creation sharing "/schedules".
    CensusEntry {
        family: "schedules",
        methods: &["GET", "POST"],
        path: "/schedules",
    },
    CensusEntry {
        family: "schedules",
        methods: &["GET"],
        path: "/schedules/result",
    },
    CensusEntry {
        family: "schedules",
        methods: &["POST"],
        path: "/schedules/preview",
    },
    CensusEntry {
        family: "schedules",
        methods: &["POST"],
        path: "/schedules/pause-all",
    },
    CensusEntry {
        family: "schedules",
        methods: &["POST"],
        path: "/schedules/resume-all",
    },
    CensusEntry {
        family: "schedules",
        methods: &["POST"],
        path: "/schedules/{schedule}/pause",
    },
    CensusEntry {
        family: "schedules",
        methods: &["POST"],
        path: "/schedules/{schedule}/resume",
    },
    CensusEntry {
        family: "schedules",
        methods: &["POST"],
        path: "/schedules/{schedule}/renew",
    },
    CensusEntry {
        family: "schedules",
        methods: &["POST"],
        path: "/schedules/{schedule}/delete",
    },
];

/// Whether the census declares this method on this path. A caller that holds a
/// declared table of its own — the host-grant table — reads it here rather than
/// trusting a path someone remembered to update.
pub fn census_mounts(method: &str, path: &str) -> bool {
    CENSUS
        .iter()
        .any(|entry| entry.path == path && entry.methods.contains(&method))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Body;
    use axum::http::Method;
    use reasonix_session::memory::FilesystemMemoryStore;
    use std::sync::Arc;
    use tower::ServiceExt as _;

    /// Scans the production `src/` tree for the first string literal after
    /// each `.route(` call. Inline `#[cfg(test)]` modules are stripped, and
    /// `*_tests.rs` sidecars are excluded — the same split the Go oracle uses
    /// for `_test.go`.
    fn source_registrations() -> Vec<String> {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut routes = Vec::new();
        scan_dir(&src, &mut routes);
        routes.sort();
        routes.dedup();
        routes
    }

    fn scan_dir(dir: &std::path::Path, routes: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                scan_dir(&path, routes);
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.ends_with(".rs") || name.ends_with("_tests.rs") {
                continue;
            }
            let Ok(body) = std::fs::read_to_string(&path) else {
                continue;
            };
            let production = match body.find("#[cfg(test)]") {
                Some(index) => &body[..index],
                None => &body[..],
            };
            // Drop `//` line comments and doc comments so a mention of the
            // `.route(` spelling in a note is not read as a registration.
            let production: String = production
                .lines()
                .filter(|line| {
                    let trimmed = line.trim_start();
                    !trimmed.starts_with("//")
                })
                .collect::<Vec<_>>()
                .join("\n");
            let mut from = 0;
            while let Some(call) = production[from..].find(".route(") {
                let at = from + call;
                let after = &production[at + ".route(".len()..];
                if let Some(quote) = after.find('"') {
                    let literal: String = after[quote + 1..]
                        .chars()
                        .take_while(|&c| c != '"')
                        .collect();
                    routes.push(literal);
                }
                from = at + ".route(".len();
            }
        }
    }

    #[test]
    fn census_covers_every_production_registration() {
        let mut from_census: Vec<String> = CENSUS.iter().map(|e| e.path.to_owned()).collect();
        from_census.sort();
        let from_source = source_registrations();
        assert_eq!(
            from_source, from_census,
            "route census drifted from the .route(...) calls in src/; add the family \
             to CENSUS or remove a stray production registration"
        );
    }

    #[test]
    fn per_family_counts_match_the_frozen_matrix() {
        let mut counts: Vec<(&str, usize)> =
            CENSUS
                .iter()
                .fold(Vec::<(&str, usize)>::new(), |mut acc, entry| {
                    match acc.iter_mut().find(|(family, _)| *family == entry.family) {
                        Some((_, count)) => *count += 1,
                        None => acc.push((entry.family, 1)),
                    }
                    acc
                });
        counts.sort_by_key(|(family, _)| *family);
        // The matrix this wave freezes: forty-five families, two hundred
        // eighty-five mounted templates, each number the sum of the vec below.
        // New families land here as their runtime slices do.
        assert_eq!(
            counts,
            vec![
                ("auto_archive", 1),
                ("backups", 1),
                ("boundary", 12),
                ("browser", 3),
                ("commands", 14),
                ("events", 2),
                ("feedback", 7),
                ("git", 14),
                ("history", 4),
                ("hooks", 2),
                ("hub", 20),
                ("inbox", 8),
                ("jobs", 2),
                ("machine", 10),
                ("market", 2),
                ("mcp", 12),
                ("memory", 10),
                ("network", 2),
                ("peers", 2),
                ("permissions", 3),
                ("plugins", 7),
                ("presets", 4),
                ("providers", 12),
                ("readmodels", 9),
                ("remote", 14),
                ("roles", 3),
                ("roots", 2),
                ("running_work", 3),
                ("schedules", 9),
                ("sessions", 3),
                ("settings", 14),
                ("share", 7),
                ("skills", 5),
                ("status", 1),
                ("storage", 3),
                ("terminals", 7),
                ("tool_calls", 1),
                ("tree", 17),
                ("trust", 1),
                ("update", 8),
                ("usage", 2),
                ("window", 7),
                ("wirelog", 2),
                ("workspace", 9),
                ("worktree", 4),
            ]
        );
    }

    async fn wrong_method_status(
        router: Router,
        method: Method,
        path: &str,
    ) -> (axum::http::StatusCode, String) {
        let request = axum::extract::Request::builder()
            .method(method)
            .uri(path)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::empty())
            .unwrap();
        let response = router.oneshot(request).await.expect("router call");
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    /// Every mounted family answers a wrong method with the typed 405 envelope
    /// (`request.method_not_allowed`), not an axum default and not a handler
    /// that only sees the accepted verb.
    #[tokio::test]
    async fn mounted_families_reject_wrong_methods_with_the_envelope() {
        let broadcaster = Arc::new(crate::broadcaster::Broadcaster::new());
        let wire = Arc::new(crate::wirelog::WireLog::new());
        let config_path = reasonix_config::user_config_path();
        let memory: Option<Arc<FilesystemMemoryStore>> = None;
        let terminals = crate::terminals::terminals_routes(crate::terminals::TerminalPane::new(
            Arc::new(crate::terminals::PaneTerminals::new(None)),
            "r1".to_owned(),
            String::new(),
        ));

        // One git surface for the whole family's wrong-verb cases: the bare target
        // resolves nothing, so every case below stops at the method fallback.
        let git = crate::workspace_git::git_routes(crate::workspace_git::GitTarget {
            root: String::new(),
            home: std::path::PathBuf::new(),
            ctrl: None,
        });
        let cases: Vec<(&str, Router, Method, &str)> = vec![
            (
                "events",
                crate::eventstream::events_routes(Some(broadcaster), None),
                Method::POST,
                "/events",
            ),
            (
                "events",
                crate::eventstream::events_routes(None, None),
                Method::POST,
                "/events/replay",
            ),
            (
                "status",
                crate::status::status_routes(None, None, std::path::PathBuf::from(".")),
                Method::POST,
                "/status",
            ),
            (
                "hooks",
                crate::hook_routes::hook_routes(std::path::PathBuf::from("."), String::new()),
                Method::PUT,
                "/hooks",
            ),
            (
                "hooks",
                crate::hook_routes::hook_routes(std::path::PathBuf::from("."), String::new()),
                Method::GET,
                "/hooks/dry-run",
            ),
            (
                "memory",
                crate::memory::memory_routes(memory.clone(), config_path.clone(), None),
                Method::POST,
                "/memory/suggestions",
            ),
            (
                "memory",
                crate::memory::memory_routes(memory.clone(), config_path.clone(), None),
                Method::GET,
                "/memory/suggestions/accept",
            ),
            (
                "memory",
                crate::memory::memory_routes(memory, config_path.clone(), None),
                Method::GET,
                "/memory/suggestions/dismiss",
            ),
            (
                "commands",
                crate::commands::command_routes(None),
                Method::GET,
                "/submit",
            ),
            (
                "commands",
                crate::commands::command_routes(None),
                Method::GET,
                "/cancel",
            ),
            (
                "commands",
                crate::commands::command_routes(None),
                Method::GET,
                "/new",
            ),
            (
                "commands",
                crate::commands::command_routes(None),
                Method::GET,
                "/approve",
            ),
            (
                "commands",
                crate::commands::command_routes(None),
                Method::GET,
                "/answer",
            ),
            (
                "commands",
                crate::commands::command_routes(None),
                Method::GET,
                "/rewind/commit",
            ),
            (
                "commands",
                crate::commands::command_routes(None),
                Method::PUT,
                "/rewind/undo",
            ),
            (
                "commands",
                crate::commands::command_routes(None),
                Method::GET,
                "/rewind/prepare",
            ),
            (
                "commands",
                crate::commands::command_routes(None),
                Method::GET,
                "/rewind/file/prepare",
            ),
            (
                "commands",
                crate::commands::command_routes(None),
                Method::GET,
                "/rewind/file/commit",
            ),
            (
                "commands",
                crate::commands::command_routes(None),
                Method::GET,
                "/resume",
            ),
            (
                "tool_calls",
                crate::tool_calls::tool_call_routes(None),
                Method::GET,
                "/tool-calls/c1/cancel",
            ),
            (
                "inbox",
                crate::inbox::inbox_routes(None),
                Method::DELETE,
                "/inbox",
            ),
            (
                "inbox",
                crate::inbox::inbox_routes(None),
                Method::GET,
                "/inbox/items",
            ),
            (
                "peers",
                crate::peers::peers_routes(None),
                Method::POST,
                "/peers",
            ),
            (
                "peers",
                crate::peers::peers_routes(None),
                Method::GET,
                "/peers/send",
            ),
            (
                "running_work",
                crate::processes::running_work_routes(None),
                Method::POST,
                "/processes",
            ),
            (
                "running_work",
                crate::processes::running_work_routes(None),
                Method::POST,
                "/subagents",
            ),
            (
                "running_work",
                crate::processes::running_work_routes(None),
                Method::POST,
                "/subagents/r1/transcript",
            ),
            (
                "wirelog",
                crate::wirelog::trajectory_routes(wire.clone(), None),
                Method::POST,
                "/trajectory",
            ),
            (
                "wirelog",
                crate::wirelog::surface_routes(wire, None),
                Method::POST,
                "/extensions/surfaces",
            ),
            ("terminals", terminals.clone(), Method::DELETE, "/terminals"),
            (
                "terminals",
                terminals.clone(),
                Method::POST,
                "/terminals/shells",
            ),
            ("terminals", terminals.clone(), Method::GET, "/terminals/t1"),
            (
                "terminals",
                terminals.clone(),
                Method::GET,
                "/terminals/t1/input",
            ),
            (
                "terminals",
                terminals.clone(),
                Method::PATCH,
                "/terminals/t1/resize",
            ),
            (
                "terminals",
                terminals.clone(),
                Method::PUT,
                "/terminals/t1/restart",
            ),
            ("terminals", terminals, Method::POST, "/terminals/t1/stream"),
            (
                "browser",
                crate::browser::browser_routes(None),
                Method::POST,
                "/browser/tabs",
            ),
            (
                "browser",
                crate::browser::browser_routes(None),
                Method::GET,
                "/browser/open",
            ),
            (
                "browser",
                crate::browser::browser_routes(None),
                Method::GET,
                "/browser/close",
            ),
            ("git", git.clone(), Method::POST, "/changes"),
            ("git", git.clone(), Method::POST, "/workspace/branches"),
            ("git", git.clone(), Method::GET, "/changes/stage"),
            ("git", git.clone(), Method::GET, "/changes/discard"),
            ("git", git.clone(), Method::POST, "/git/repos"),
            ("git", git.clone(), Method::POST, "/workspace/git/log"),
            ("git", git.clone(), Method::GET, "/commit/propose"),
            ("git", git.clone(), Method::GET, "/commit"),
            ("git", git, Method::GET, "/workspace/branch/switch"),
            (
                "readmodels",
                crate::readmodels::readmodel_routes(
                    None,
                    None,
                    std::path::PathBuf::new(),
                    reasonix_config::RootEnv::default(),
                ),
                Method::POST,
                "/checkpoints",
            ),
            (
                "sessions",
                crate::session_flags::delete_session_routes(crate::session_flags::DeleteTarget {
                    hub: Arc::new(reasonix_session::hub::Hub::new(
                        reasonix_session::hub::HubPaths {
                            state_root: std::path::PathBuf::new(),
                        },
                    )),
                    ctrl: None,
                }),
                Method::GET,
                "/delete-session",
            ),
        ];

        for (family, router, method, path) in cases {
            let method_label = method.as_str().to_owned();
            let (status, body) = wrong_method_status(router, method, path).await;
            assert_eq!(
                status,
                axum::http::StatusCode::METHOD_NOT_ALLOWED,
                "{family} {method_label} {path} must be 405"
            );
            let envelope: serde_json::Value = serde_json::from_str(&body)
                .unwrap_or_else(|e| panic!("{family} {path} 405 body is not JSON ({e}): {body}"));
            assert_eq!(
                envelope["code"],
                crate::refuse::METHOD_NOT_ALLOWED,
                "{family} {path} 405 must carry the typed envelope code"
            );
        }
    }
}
