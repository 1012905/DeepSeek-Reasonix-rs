---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-11
---

# Parity Triage

Living document: re-sorts the residual rows of `docs/parity/LEDGER.md` into
waves. Counts at review time, on main `43253b867`, reviewed 2026-12-11:
**644 rows — done 608 / wip 2 / deferred 34 / todo 0**. `cargo xtask parity
--check` prints `OK (644 rows; wip: 2, done: 608, deferred: 34)`.

## Updating this document

- Re-run `cargo xtask parity` and refresh the count line before each wave lands.
- Move a row between tiers when its residual, or the missing machine it waits on, changes.
- A row that reaches `done` leaves its tier; its `LEDGER.md` Evidence cell is the record of where it went.
- Never delete a tier without recording where its rows went.
- Rows close in the ledger; this file only re-sorts them.

## A — small residual, clear criteria, no layering risk

Empty at the 2026-12-11 review. All eight rows this tier carried read `done`
in `LEDGER.md`, each with its own evidence:

| Row | Where it landed (`LEDGER.md` Evidence) |
|---|---|
| SESS-086 | `core/crates/serve/tests/workspace_list_surface.rs` and `workspace_list.rs::route_tests` — capacity, ordering, add/keep/forget/move/place |
| TOOL-052 | `editsource.rs::check_read_target_access`, then the write/edit/move read-scope tests and the network-path refusals |
| CONFIG-019 | `core/crates/config/src/dotenv.rs` parser/filter tests; two-phase load under `tests::the_two_phases_keep_project_expansion_and_credentials_apart` |
| PATHS-003 | `config::roots` derived config, credentials, lease and worktree paths |
| TOOL-057 | `tests/divergence_boundary.rs` pins D1/D2/D4; D3/D5/D6/D7 stay documented conclusions, not tests |
| TOOL-056 | `delete_symbol` over `goscan.rs`; `open_registry` takes `protect_views` from `changed_files_protected()` |
| PATHS-013 | `support.rs`, `legacy.rs`, `migration.rs::migrate_legacy_if_needed_for_root` |
| SESS-055 | `state/src/checkpoint/blob_path_tests.rs` capture and compare-identity cases |

## B — every row that is still not done

Recomputed from `LEDGER.md` on 2026-12-11: 37 rows. Three are `wip` and name
their residual in the Evidence cell; the other 34 are `deferred` and name a
target release there. Grouped by the crate that owns the work.

| Crate lane (ledger Area) | Rows still not done |
|---|---|
| `reasonix-cli` (CLI) | CLI-040 `deferred` → 1.1.0; CLI-044 `deferred` → 0.12.0 |
| `reasonix-config` (Config) | CONFIG-001 → 1.1.0; CONFIG-020 → 0.11.0; CONFIG-027 `wip` |
| `reasonix-ext` (EXT) | EXT-016 → 0.12.0; EXT-045 → 0.12.0 |
| `reasonix-ext` (MCP) | MCP-028 → 1.1.0; MCP-035 → 1.1.0; MCP-036 `wip` |
| `reasonix-serve` (HTTP) | ROUTE-001, ROUTE-029, ROUTE-031 — all → 0.11.0 |
| `reasonix-serve` (SSE) | SSE-001 → 0.11.0 |
| `gui/apps/reasonix-studio-host` (Host) | HOST-001, HOST-024, HOST-027 → 0.12.0; HOST-002, HOST-031 → 1.1.0; HOST-034 → 0.11.0 |
| `reasonix-config` (Paths) | PATHS-012 → 1.1.0; PATHS-017 → 0.11.0, waiting on the control kernel |
| `reasonix-session` / `reasonix-state` (Session) | SESS-035, SESS-038, SESS-049, SESS-051, SESS-057, SESS-061 — all → 0.11.0 |
| `reasonix-tools` (Tools) | TOOL-038 … TOOL-043 → 0.11.0; TOOL-006, TOOL-044 → 1.1.0 |

The 2 `wip` rows are the only rows in flight:

- CONFIG-027 — CLI half wired: `mcp list/add/remove/import` run config-backed bodies, and the
  TOML writer spells the transport key `type`. Still wip: no `POST /mcp/install` handler, no
  activation store for `install_user_plugin_for_root`, and no caller of `assembly::boot::plan`.
- MCP-036 — the assembly consumer landed (`assembly::mcp_live::connect_live`, five tests):
  it pins the catalog it listed and hands one guard to the session and the adapter; still
  wip because no binary reaches `connect_live` yet and the adapter is not bound through
  the tools registry's `BindMcpFn` seam.

Each Evidence cell states the residual.

EXT-016, EXT-045, HOST-034, SESS-049/051/057/061 and ROUTE-001 also appear
under Hard bones: B records the wiring wait, Hard bones the missing machine.

## Hard bones — architecture rewrite or undecided layering call

| Row | Residual | First step |
|---|---|---|
| EXT-016, EXT-045 | `reasonix-ext → reasonix-provider` decision; another agent is changing these — do not touch | Leave to that line; revisit after the decision lands |
| HOST-034 | Five hub capability slots (tray, asks, remote, decorate sink, grant) + background cleanup reconciler + `OpenOnFallbackModel`; blocked on missing machines | Wait for those machines; do not stub the hub |
| SESS-049, SESS-051, SESS-057, SESS-061 | Missing control-kernel or delegation runtime slice | Port the controller runtime slice |
| ROUTE-001 | Only the hub subset is mounted (47 registrations in `route_census.rs`); the per-runtime families wait for their runtime | Land with the controller slice |

Rows that left this tier at the 2026-12-11 review, now `done`: CONFIG-016,
CONFIG-017, CONFIG-030, MCP-032, MCP-037, ROUTE-002, SESS-050, SESS-052,
SESS-069. Their Evidence cells carry the proofs.

## Criteria unclear — settle semantics before writing code

Empty at the 2026-12-11 review. SESS-055, MCP-019 and CONFIG-017 all read
`done`; the bounded preimage, the lock scope and the empty-versus-absent
selection are settled in their Evidence cells.

## Next wave — the 16 host-only routes with no handler

`core/crates/serve/src/reach.rs` declares `HOST_ONLY_ROUTES`: 28 method/path
pairs that send data off this machine, destroy it, or act for the account the
window is signed in as. The list is frozen by
`reach.rs::tests::host_only_table_is_the_frozen_28_routes`. Go's
`host_routes.go:16-44` carries 27 of them: the 28th, `POST /network`, is this
tree's deliberate divergence, recorded in ROUTE-016 and HOST-075, and it is
mounted (`network.rs`), so it joins none of the 16 pairs below.

Eleven pairs left this gap in the 2026-12-11 wave: `trust_routes.rs` mounts
`POST /workspace-trust`, `hook_routes.rs` mounts `POST /hooks` on the runtime
mux (bare paths reach them through `routeDefault`), and `plugin_routes.rs`
mounts the three plugin mutations on the host mux.

`mcp_routes.rs` mounts the six MCP mutations on the runtime mux. Sixteen pairs
remain.

The declaration is not the mounting. `router.rs:197-290` mounts `/runtimes`,
`/tree*`, `/device*`, `/guard`, the `/rt/{id}` dispatch and the merged group
modules; `trust_routes.rs`, `hook_routes.rs`, `plugin_routes.rs` and
`mcp_routes.rs` are the only other modules that name one of these paths in a
`.route(...)` call.

A window request reaches no handler and falls to `route_default`
(`router.rs:691`): it serves the first local runtime unprefixed, or answers
`hub.no_runtime_open` with 503.

A paired device is refused earlier with the frozen 404 `DEVICE_HOST_ONLY`
(`reach::device_host_only`), pinned at `router_tests.rs:662` for routes this
build has not mounted.

| Group | Method path (16 pairs) |
|---|---|
| Terminals (8) | GET /terminals/shells · GET /terminals · POST /terminals · DELETE /terminals/{id} · POST /terminals/{id}/restart · POST /terminals/{id}/resize · POST /terminals/{id}/input · GET /terminals/{id}/stream |
| Market (2) | POST /market/install · POST /market/mine/install |
| Git (3) | GET /git/push · POST /git/push · POST /changes/discard |
| Feedback board (3) | GET /feedback/board/me · POST /feedback/board/join · POST /feedback/board/leave |

The frontend already drives 12 of the 16. `sse_terminal.ts` calls all eight
terminal pairs, `sse_ext.ts` `POST /market/install`, and `sse_workspace.ts` the
three git pairs.

The remaining four — `POST /market/mine/install` and the three
`/feedback/board` pairs — have no caller under `gui/desktop-tauri` in this
tree. Unverified whether another frontend or a future pane drives them.

The plugins, hooks and MCP families now mount:

- plugins: `GET /plugins`, `POST /plugins/plan`, `POST /plugins/install`,
  `POST /plugins/enabled`, `DELETE /plugins/{name}`, `GET /plugins/{name}/export`
- hooks: `GET /hooks`, `POST /hooks`, `POST /hooks/dry-run`
- MCP: `GET /mcp`, `POST /mcp/parse`, `POST /mcp/install`, `POST /mcp/remove`,
  `POST /mcp/reconnect`, `POST /mcp/signin`, `POST /mcp/upgrade`,
  `POST /mcp/trust`, `POST /mcp/enabled`, `POST /mcp/load`, `POST /mcp/follow`

`POST /market/plan` and `GET /market/packages` are still mounted nowhere.

Open gap: the hooks editor writes `<home>/settings.json` and
`<root>/.reasonix/settings.json`, and its dry run executes the command it is
handed. The kernel does not yet load or run those hooks.

No executor over the 14 events exists in `core/crates`, and
`ext::adapters::hook_contribution` has no production caller. The Studio hooks
page is a real surface over settings nothing consumes; wiring the engine is
still owed.

Second open gap: no session binds an MCP tool.
`OpenRuntimeRequest::mcp_bindings` has no producer in this tree, so a server
configured at boot or installed from Studio reaches the window's directory but
never the model's tool list.

The MCP install route stays honest about it: `reconnect`/`signin` are typed
501s, and a fresh install reports zero tools.

Neither gate catches this. `cargo xtask ports` prints `OK (87 host routes, 84
driven, 4 baselined undriven)` and `reclaimable: /host/settings/:param`; it
census-scans `.route(...)` literals (`xtask/src/ports.rs:78-131`), so an
unmounted route is outside its host set.

`cargo xtask parity --check` judges row statuses and evidence, not route mounting.
