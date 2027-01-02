//! Vite dev-proxy cross-check (contract `docs/contracts/http.md` §6, ledger
//! ROUTE-033).
//!
//! The dev server proxies a declared list of path prefixes (`ROUTES` in
//! `GUI/desktop-tauri/vite.config.ts`) to a running kernel and answers everything
//! else with the SPA shell. A kernel route missing from that list therefore
//! answers HTML where JSON belongs — indistinguishable from a broken endpoint,
//! and only in `vite dev`, so tests and production stay green while the thing
//! a developer is looking at does not work. The test guard below holds the two
//! lists together, the way the Go reference's `route_parity_test.go` does.
//!
//! ## Classification of a route with no counterpart
//!
//! The cross-check on either side classifies every unmatched entry one of
//! three ways before anything changes:
//!
//! - **(a) Implemented but undocumented** — the Rust kernel serves a route no
//!   proxy prefix covers. None in this build: every registered route in the
//!   guard's `KERNEL_ROUTES` is reached by a declared prefix, and no hidden
//!   handler was found outside the route tables.
//! - **(b) Documented but unimplemented** — a prefix the Go kernel serves but
//!   whose Rust slice has not landed yet. Those slices are tracked under their
//!   own wip ROUTE rows (events mux, write-side command verbs, host/desktop
//!   surface); this row does not implement them, it only records that the gap
//!   is a pending port, not a stale prefix.
//! - **(c) Stale on both sides** — `STALE_PROXY_PREFIXES`: no Go kernel route,
//!   no frontend caller. The proxy entry is preserved as-is (contract §8.1);
//!   the Rust matrix must not be "completed" against them.
//!
//! A third group is neither kernel routes nor stale entries:
//! `NON_KERNEL_PREFIXES` are answered outside this crate's router — by the
//! dynamic runtime dispatch, the device gate, or the desktop host's own relay
//! surface — so their absence from the literal route table is intentional.

#[cfg(test)]
mod tests {
    /// Production paths this crate's router registers (hub-level and
    /// per-runtime), read from the `.route(...)` calls in `src/`. Held as a
    /// frozen table the tests drift-check against the source, the same pattern
    /// as `reach.rs`'s host-only/window tables.
    const KERNEL_ROUTES: &[&str] = &[
        // Hub-level (`router.rs`).
        "/runtimes",
        "/runtimes/{id}/close",
        "/tree",
        // The hub's own changes fan-out (Go registerTreeRoutes, hub.go:545).
        "/tree/events",
        "/tree/workspaces",
        "/tree/workspaces/remove",
        "/tree/workspaces/move",
        "/tree/sessions/import-legacy",
        "/tree/sessions/import-native",
        "/tree/sessions/pin",
        "/tree/sessions/pins",
        "/tree/sessions/move",
        "/tree/sessions/move-to",
        "/tree/sessions/rename",
        "/tree/sessions/auto-name",
        "/tree/sessions/viewed",
        "/tree/sessions/archive",
        "/tree/sessions/remove",
        "/tree/sessions/export",
        // Go registers the archiving pane beside the session marks (hub.go:547).
        "/auto-archive",
        "/device",
        "/device/leave",
        "/guard",
        "/provider-setup",
        // The link-layer questions a remote dial parks on (Go registerAskRoutes,
        // ask.go), merged only behind a broker.
        "/asks",
        "/asks/{id}/answer",
        "/appearance",
        "/appearance/wallpaper",
        "/appearance/wallpaper/scene",
        "/appearance/wallpaper/{name}",
        "/themes",
        "/themes/import",
        "/themes/folder",
        "/themes/{pack}",
        "/themes/{pack}/{asset}",
        // The installed plugin-package registry (docs/PLUGIN_PACKAGES.md).
        "/plugins",
        "/plugins/plan",
        "/plugins/install",
        "/plugins/enabled",
        "/plugins/{name}",
        "/plugins/{name}/export",
        // The community registry's browse pair (market.go:31-32).
        "/market/packages",
        "/market/packages/{handle}/{name}",
        "/providers",
        "/providers/protocols",
        "/providers/probe",
        // The machine-settings face and the machine routes it answers.
        "/host/settings/{*rest}",
        "/welcome",
        "/models",
        "/model",
        "/default-model",
        // The network pane's read and save (hub_settings.go:31-32), machine mux,
        // and the live probe (`:33`) the same pane drives.
        "/network",
        "/network/diagnose",
        // The boundary panes (boundary.go), one `[agent]` key each.
        "/plan-approval",
        "/default-mode",
        "/subagent-claims",
        "/write-lease",
        "/browser-tools",
        "/present-files",
        "/shell",
        // boundary.go:23-24: the jail pane, gated on the write only.
        "/sandbox",
        // peers.go:29-33: the messaging pane and the two spool verbs of the runtime
        // that bound a directory, all reached by the `/peers` prefix the shell drives.
        "/peers/settings",
        "/peers",
        "/peers/send",
        // processes.go:11-14 and subagents.go:18-21: the running-work family on the
        // runtime mux, reached by the `/processes` and `/subagents` prefixes.
        "/processes",
        "/subagents",
        "/subagents/{run}/transcript",
        // The window/desktop config panes: tray and notifications on the hub
        // host mux (tray.go, notifications.go), trace-export, mods and the
        // surface slots on the runtime mux (observability.go, mods.go,
        // surfaces.go), web access on the machine-settings mux
        // (web_access_settings.go).
        "/tray/prefs",
        "/notifications",
        "/observability",
        "/mods/settings",
        "/surfaces",
        // The window's own machine (hub.go:557-558, hub_picker.go): what it can
        // do, and the one folder it is asked for.
        "/host/capabilities",
        "/host/pick-folder",
        "/web-access-settings",
        // web_access_settings.go:15: the pane's live probe of the saved
        // SearXNG address.
        "/web-access-settings/probe",
        // The machine-config settings panes (persona_settings.go and the four
        // sibling handlers, changed_settings.go, tool_settings.go,
        // config_file.go, settings.go:121): persona rides the runtime mux
        // beside the boundary panes; the preset and effort writes carry the
        // family's session-state half (settings.go:20-35, effort_switch.go).
        "/persona",
        "/ask-timeout",
        "/session-ref-settings",
        "/session/tail",
        "/progress-watch",
        "/feedback-level-notices",
        "/settings-changed",
        "/tools",
        "/tools/disabled",
        "/config/problem",
        "/config/repair",
        "/tool-approval-mode",
        "/plan",
        "/preset",
        "/effort",
        // The display panes (changed_files_settings.go, fold_work_settings.go,
        // turn_narration_settings.go): drawing flags, ungated on both sides.
        "/changed-files-settings",
        "/fold-work-settings",
        "/turn-narration-settings",
        "/config-import/sources",
        "/config-import/plan",
        "/config-import/run",
        "/providers/presets",
        "/providers/presets/install",
        "/providers/edit",
        "/providers/remove",
        "/providers/display-name",
        "/providers/check",
        // The one-model billable check the add flow's turn probe drives.
        "/providers/check/model",
        "/providers/health",
        "/providers/health/settings",
        // The shell's log folder and its crash files (studio_logs.go).
        "/studio/logs",
        "/rt/{id}/",
        "/rt/{id}/{*rest}",
        // Per-runtime, mounted under the runtime prefix.
        "/mcp",
        "/mcp/parse",
        "/mcp/install",
        "/mcp/remove",
        "/mcp/reconnect",
        "/mcp/signin",
        "/mcp/upgrade",
        "/mcp/trust",
        "/mcp/enabled",
        "/mcp/load",
        "/mcp/follow",
        "/capability-scope",
        "/skills",
        "/skills/enabled",
        "/skills/remove",
        "/skills/{name}/update/plan",
        "/skills/{name}/update/apply",
        "/terminals",
        "/terminals/shells",
        "/terminals/{terminal}",
        "/terminals/{terminal}/restart",
        "/terminals/{terminal}/resize",
        "/terminals/{terminal}/input",
        "/terminals/{terminal}/stream",
        "/browser/tabs",
        "/browser/open",
        "/browser/close",
        "/sessions",
        "/sessions/viewed",
        // The runtime-side erase of a listed conversation (routes.go:128).
        "/delete-session",
        "/workspace-trust",
        "/workspace/roots",
        "/workspace/roots/remove",
        "/workspaces",
        "/workspace/files",
        "/workspace/file",
        "/workspace/preview/info",
        "/workspace/preview/content",
        "/workspace/image",
        "/workspace/editor",
        "/workspace/open-document",
        // The switch and the worktree machine (routes.go:112-115, commit.go:25).
        "/workspace",
        "/workspace/worktree-sources",
        "/workspace/prepare",
        "/workspace/prepare/{operation}",
        "/workspace/prepare/{operation}/cancel",
        // The workspace git surface (commit.go:15-30).
        "/changes",
        "/changes/diff",
        "/git/commit",
        "/git/commit/diff",
        "/workspace/git",
        "/workspace/branches",
        "/changes/stage",
        "/changes/discard",
        "/git/push",
        "/git/repos",
        "/workspace/git/log",
        "/workspace/branch/switch",
        "/commit/propose",
        "/commit",
        "/submit",
        "/cancel",
        "/new",
        "/approve",
        "/answer",
        // routes.go:78: the goal pane's set/clear write.
        "/goal",
        "/rewind/commit",
        "/rewind/undo",
        "/rewind/prepare",
        "/rewind/file/prepare",
        "/rewind/file/commit",
        // The conversation cut (routes.go:65, branch_at.go:18).
        "/branch/at",
        // The transcript swap (routes.go:82).
        "/resume",
        // The running tool-call stop (tool_calls.go).
        "/tool-calls/{call}/cancel",
        "/status",
        "/todos",
        "/context",
        "/context/window",
        "/compaction",
        "/execution-graph",
        // The rewind picker's checkpoint list (routes.go:86).
        "/checkpoints",
        "/balance",
        "/adjudications",
        "/display-currency",
        "/events",
        "/events/replay",
        // The pending queue (inbox.go:13-24).
        "/inbox",
        "/inbox/items",
        "/inbox/items/{item}",
        "/inbox/items/{item}/retry",
        "/inbox/items/{item}/refresh",
        "/inbox/move",
        "/inbox/pause",
        "/inbox/resume",
        // The schedules board (schedules.go:14-23), per-runtime like Go :62.
        "/schedules",
        "/schedules/result",
        "/schedules/preview",
        "/schedules/pause-all",
        "/schedules/resume-all",
        "/schedules/{schedule}/pause",
        "/schedules/{schedule}/resume",
        "/schedules/{schedule}/renew",
        "/schedules/{schedule}/delete",
        "/memory",
        "/memory/save",
        "/memory/forget",
        "/memory/confirm",
        "/memory/revisions",
        "/memory/restore",
        "/memory/suggestions",
        "/memory/suggestions/accept",
        "/memory/suggestions/dismiss",
        "/memory/proactive",
        "/history",
        "/history/page",
        "/history/tool/{call}",
        // The rail's search reads the hub's projection, not a runtime (hub_tree.go:31).
        "/history/search",
        "/hooks",
        "/hooks/dry-run",
        "/trajectory",
        "/extensions/surfaces",
        "/extensions/reload",
        // Desktop auto-update surface (host-mounted by this crate).
        "/studio/versions",
        "/studio/versions/{version}/notes",
        "/studio/pin",
        "/studio/update-mode",
        "/update/install",
        "/update/cancel",
        "/update/restart",
        "/update/health",
        // Machine-level usage reads (usage.go).
        "/usage",
        "/usage/upload",
        // The storage pane (storage.go:115-117): the survey read, the dry-run
        // plan, and the one move at a time.
        "/storage",
        "/storage/plan",
        "/storage/move",
        // The feedback family (feedback.go:60-77): the env read, the reporter's own
        // list, and the five writes the Studio pane drives.
        "/feedback/env",
        "/feedback/mine",
        "/feedback",
        "/feedback/{receipt}/reply",
        "/feedback/{receipt}/seen",
        "/feedback/promotion/ack",
        "/feedback/{receipt}/withdraw",
        // The backup-file catalog (`backup_file.go:46`): the one mounted arm of
        // the family; export, preview and apply have no kernel producer.
        "/backups/file",
        // The preset family (agent_presets.go:19-49, :48, :170-179): the three
        // reads and the default write; Go's other mutations stay unmounted
        // (HOST-078, HOST-113).
        "/agent-presets",
        "/agent-presets/{id}",
        "/agent-presets/{id}/export",
        "/agent-presets/default",
        // Remote panes (hub.go:560-572, remote_session_flags.go:9-12): mounted,
        // and every verb answers the unconfigured-arm refusal.
        "/remotes",
        "/remotes/candidates",
        "/remotes/wsl",
        "/remotes/{host}/dirs",
        "/remotes/{host}/probe",
        "/remotes/{host}/workspaces",
        "/remotes/{host}/workspaces/remove",
        "/remotes/{host}/place",
        "/remotes/{host}/sessions/archive",
        "/remotes/{host}/sessions/pin",
        "/remotes/{host}/sessions/remove",
        "/remotes/{host}/sessions/viewed",
        "/remotes/remove",
        "/remotes/open",
        // The window's phone door (device_share_routes.go `registerShareRoutes`),
        // merged only behind a share. `/share/cloud-offer` stays unmounted: no
        // relay is wired and the shell never calls it.
        "/share",
        "/share/open",
        "/share/close",
        "/share/remember",
        "/share/port",
        "/share/offer",
        "/share/revoke",
        // The approval boundary, the role table and the job panel
        // (boundary.go:17-19, roles.go:48-51, jobs.go:9-10).
        "/permissions",
        "/permissions/revoke",
        "/permissions/remembered/revoke",
        "/roles",
        "/roles/overrides",
        "/roles/overrides/clear",
        "/jobs/{job}/cancel",
        "/jobs/{job}/output",
    ];

    /// Proxy prefixes frozen stale by contract §6 / §8.1: no kernel route in
    /// the Go reference and no caller in the preserved frontend. `/fork`
    /// survives only in the Go tree-write list (`hub_sync.go:86`), mirrored in
    /// `router::tree_write`; it never matches a route.
    const STALE_PROXY_PREFIXES: &[&str] = &["/fork", "/decision-models", "/receipt-settings"];

    /// Proxy prefixes answered outside this crate's router, so their absence
    /// from the literal route table is intentional:
    ///
    /// - `/rt` — the dynamic runtime prefix, registered as `/rt/{id}/` and
    ///   stripped before the runtime's own mux serves its unprefixed routes
    ///   (hub.go:550). The two dispatch patterns under it are the only routes
    ///   this crate mounts for the prefix.
    /// - `/pair` — answered inside the device gate (`device_gate.go:77`), not
    ///   on any mux.
    /// - `/remote` — the desktop host's own relay surface (`/remote/relay/...`);
    ///   the kernel serve crate does not serve it.
    const NON_KERNEL_PREFIXES: &[&str] = &["/rt", "/pair", "/remote"];

    /// Paths the dev server serves itself, never proxied to the kernel: the
    /// SPA shell and Vite's own assets (Go `notProxied`).
    fn not_proxied(path: &str) -> bool {
        path == "/" || path.starts_with("/assets/")
    }

    /// Reads the `ROUTES` prefix list from `GUI/desktop-tauri/vite.config.ts`, the
    /// Vue/Tauri port of the Studio client. Fails closed: a missing config or
    /// an empty list means this guard is watching nothing, not that there are
    /// no routes to check.
    fn proxy_prefixes() -> Vec<String> {
        let config = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../GUI/desktop-tauri/vite.config.ts");
        let body = std::fs::read_to_string(&config)
            .unwrap_or_else(|err| panic!("route proxy config {}: {err}", config.display()));

        let Some(start) = body.find("const ROUTES = [") else {
            panic!(
                "ROUTES not found in {}; this guard is watching nothing",
                config.display()
            );
        };
        let rest = &body[start + "const ROUTES = [".len()..];
        let Some(end) = rest.find(']') else {
            panic!("ROUTES list unterminated in {}", config.display());
        };
        let list = &rest[..end];

        let mut prefixes = Vec::new();
        let mut chars = list.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '"' {
                let literal: String = chars.by_ref().take_while(|&c| c != '"').collect();
                prefixes.push(literal);
            }
        }
        assert!(
            prefixes.len() >= 10,
            "read {} proxy prefixes; this guard is watching nothing",
            prefixes.len()
        );
        prefixes
    }

    /// Scans the production `src/` tree for the first string literal after
    /// each `.route(` call. Inline `#[cfg(test)]` modules are stripped,
    /// mirroring the Go oracle's skip of `_test.go` files; `*_tests.rs`
    /// sidecar files are excluded outright.
    fn source_kernel_routes() -> Vec<String> {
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
            // Drop the inline test module: its helper routers register
            // throwaway leaf routes that are not production registrations.
            let production = match body.find("#[cfg(test)]") {
                Some(index) => &body[..index],
                None => &body[..],
            };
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
    fn kernel_routes_match_the_source_registrations() {
        let mut constant: Vec<&str> = KERNEL_ROUTES.to_vec();
        constant.sort();
        let from_source: Vec<String> = source_kernel_routes();
        let from_constant: Vec<String> = constant.iter().map(|s| s.to_string()).collect();
        assert_eq!(
            from_source, from_constant,
            "KERNEL_ROUTES drifted from the .route(...) calls in src/"
        );
    }

    #[test]
    fn every_kernel_route_is_reached_by_the_dev_proxy() {
        let prefixes = proxy_prefixes();
        let mut missing = Vec::new();
        for route in source_kernel_routes() {
            if not_proxied(&route) {
                continue;
            }
            let covered = prefixes.iter().any(|p| route.starts_with(p.as_str()));
            if !covered {
                missing.push(route);
            }
        }
        assert!(
            missing.is_empty(),
            "kernel routes the dev server would answer with the SPA shell — add their prefix to ROUTES:\n  {}",
            missing.join("\n  ")
        );
    }

    #[test]
    fn stale_prefixes_match_the_frozen_contract() {
        let prefixes = proxy_prefixes();
        let kernel: Vec<&str> = KERNEL_ROUTES.to_vec();
        for stale in STALE_PROXY_PREFIXES {
            assert!(
                prefixes.iter().any(|p| p.as_str() == *stale),
                "frozen stale prefix {stale} dropped from ROUTES"
            );
            assert!(
                !kernel.iter().any(|route| route.starts_with(*stale)),
                "stale prefix {stale} reached a registered kernel route"
            );
            assert!(
                !NON_KERNEL_PREFIXES.contains(stale),
                "stale prefix {stale} misfiled as a non-kernel mount"
            );
        }
        // A stale prefix must not swallow a live route: no registered kernel
        // route begins with one of the frozen stale prefixes.
        for route in &kernel {
            assert!(
                !STALE_PROXY_PREFIXES
                    .iter()
                    .any(|stale| route.starts_with(*stale)),
                "kernel route {route} sits under a stale prefix"
            );
        }
    }

    #[test]
    fn non_kernel_prefixes_are_served_outside_this_router() {
        let prefixes = proxy_prefixes();
        let kernel: Vec<&str> = KERNEL_ROUTES.to_vec();
        for special in NON_KERNEL_PREFIXES {
            assert!(
                prefixes.iter().any(|p| p.as_str() == *special),
                "non-kernel prefix {special} dropped from ROUTES"
            );
        }
        // `/rt` mounts only its two runtime-dispatch patterns; `/pair` and
        // `/remote` mount nothing in this crate.
        let rt_routes: Vec<&str> = kernel
            .iter()
            .filter(|route| route.starts_with("/rt/"))
            .copied()
            .collect();
        assert_eq!(
            rt_routes,
            vec!["/rt/{id}/", "/rt/{id}/{*rest}"],
            "only the /rt dispatch patterns may sit under /rt"
        );
        // A segment-bound compare, not a prefix one: `/remotes` is a kernel
        // family and `/remote` is the host's relay surface, and the two share
        // their first seven characters.
        for special in ["/pair", "/remote"] {
            let under = |route: &str| {
                route
                    .strip_prefix(special)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            };
            assert!(
                !kernel.iter().any(|route| under(route)),
                "non-kernel prefix {special} reached a registered kernel route"
            );
        }
    }
}
