---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-03
---

# Parity Triage

Living document: re-sorts the residual rows of `docs/parity/LEDGER.md` into
waves. Counts at generation time: **todo 0 / wip 92 / done 550** (642 rows),
`studio` `b4f337471`, generated 2026-12-03.

## Updating this document

- Re-run `cargo xtask parity` and refresh the count line before each wave lands.
- Move a row between tiers when its residual, or the missing machine it waits on, changes.
- Never delete a tier without recording where its rows went.
- Rows close in the ledger; this file only re-sorts them.

## A — small residual, clear criteria, no layering risk

| Row | Residual | First step |
|---|---|---|
| SESS-086 | Three tree handlers unregistered; add/forget/move/place policy already in place (12 tests) | Register POST /tree/workspaces, /remove, /move against the existing handlers |
| TOOL-052 | Read-policy refusal landed; network-path refusal still unverified | Exercise the network-path refusal on the tool admission path |
| CONFIG-019 | Dotenv two-phase order, project-file-as-user-credential skip, source tracking | Port `loadDotEnvForRoot` order, credentials-path skip, `loadDotEnvFileAs` source tracking |
| PATHS-003 | Session-side derived path functions for config/credentials/leases/worktrees | Port the remaining derived fns next to `SessionDirFor`/`workspace_slug` |
| TOOL-057 | Boundary-effect tests missing; static review recorded | Add boundary-effect tests over the divergence surface |
| TOOL-056 | PathResolver / ForkFileViews outstanding | Port PathResolver and ForkFileViews |
| PATHS-013 | Ordered `MigrateLegacyIfNeededForRoot` second half | Port the ordered entry point: credential root first, TOML before config.json, pinned-home short circuit, `DEEPSEEK_API_KEY` move with warning |
| SESS-055 | Bounded preview read; partial-fingerprint loss and UTF-16 semantics unresolved (see Unclear) | Settle semantics from contract + Go, then pin the bounded preview read |

## B — component ported, production wiring missing, waits on an unported machine

Common residual: the parse/policy/component is in Rust; production wiring awaits
the owning runtime slice. Common first step: hold; wire the row when that machine
lands.

| Area | Rows |
|---|---|
| CLI | CLI-024, CLI-030, CLI-035, CLI-036, CLI-037, CLI-040, CLI-041, CLI-042, CLI-044, CLI-050 |
| CONFIG | CONFIG-001, CONFIG-002, CONFIG-006, CONFIG-012, CONFIG-014, CONFIG-016, CONFIG-017, CONFIG-020, CONFIG-027, CONFIG-030 |
| ROUTE | ROUTE-012, ROUTE-016, ROUTE-023, ROUTE-026, ROUTE-029, ROUTE-031, ROUTE-032 |
| SSE | SSE-001, SSE-011 |
| ACP | ACP-016 |
| MCP | MCP-015, MCP-018, MCP-019, MCP-028, MCP-031, MCP-034, MCP-035, MCP-036 |
| TOOL | TOOL-006, TOOL-007, TOOL-029, TOOL-038, TOOL-039, TOOL-040, TOOL-041, TOOL-042, TOOL-043, TOOL-044, TOOL-049, TOOL-051, TOOL-054, TOOL-055 |
| HOST | HOST-001, HOST-002, HOST-005, HOST-024, HOST-027, HOST-028, HOST-029, HOST-030, HOST-031 |
| PATHS | PATHS-001, PATHS-012, PATHS-017, PATHS-033 |
| SESS | SESS-035, SESS-038, SESS-047, SESS-049, SESS-050, SESS-051, SESS-052, SESS-057, SESS-060, SESS-061, SESS-069, SESS-092 |

Some CONFIG and SESS rows above also appear under Hard bones: B records the
wiring wait, Hard bones records the missing machine itself.

## Hard bones — architecture rewrite or undecided layering call

| Row | Residual | First step |
|---|---|---|
| EXT-016, EXT-045 | `reasonix-ext → reasonix-provider` decision; another agent is changing these — do not touch | Leave to that line; revisit after the decision lands |
| HOST-034 | Five hub capability keys + `OpenOnFallbackModel`; blocked on missing machines (tray tracker, asks broker, remote attacher, provider/model resolution) | Wait for those machines; do not stub the hub |
| MCP-032, MCP-037 | Ext-layer boundary tension | Resolve the ext-layer boundary call before porting |
| CONFIG-016, CONFIG-017, CONFIG-030 | Stuck behind a non-existent edit-load chain | Build the edit-load chain first |
| SESS-049, SESS-050, SESS-051, SESS-052, SESS-057, SESS-061, SESS-069 | Missing controller runtime slice | Port the controller runtime slice |
| ROUTE-001, ROUTE-002 | Follow the runtime slice | Land with the controller slice |

## Criteria unclear — settle semantics before writing code

| Row | Open question | First step |
|---|---|---|
| HOST-005 | Windows cannot name the pipe shape; pipe and plain file are the same shape there (OPEN_QUESTIONS §7) | Resolve the shape question in OPEN_QUESTIONS before porting |
| SESS-055 | Does a lost partial fingerprint error out or degrade; how is illegal UTF-16 handled | Read contract + Go source; record the decision in the PR body |
| MCP-019 | Cross-process lock granularity and failure semantics | Pin lock scope and failure mode from the reference |
| CONFIG-017 | Nil vector vs explicitly empty selection | Settle empty-vs-absent against the Go reference |
