---
owner: "@SivanCola"
backup: "@esengine"
status: active
reviewed: 2026-12-20
---

# Lane ownership and collaboration

The lane table for the Rust tree: which paths each lane owns, who the primary
and backup are under `.github/CODEOWNERS`, and the collaboration rules that
keep parallel work safe.

This file was named `agents.md` until this change. The instruction loader reads
every `AGENTS.md` in a directory chain, and Windows resolves that name onto this
one case-insensitively, so a session rooted under `docs/` loaded a lane table as
standing instructions. `docs/DOCS_STANDARD.md` §2 lists `AGENTS.md` as
machine-read and exempt from a header; this document is neither, and its name
now says so.

The crate dependency direction and the reason for each edge are fixed in
`docs/adr/0001-crate-layout.md` §4.2; this file owns paths and review
responsibility, not the layering.

## Roles

- **Primary owner** reviews and merges changes to the lane's paths; the backup
  acts when the primary is unavailable.
- **Contributor** works inside one declared lane: reads any crate, writes only
  the lane's files, and does not refactor across lane boundaries.

## Kernel lanes

All kernel paths match the default CODEOWNERS rule: primary `@esengine`,
backup `@SivanCola`. Sub-lanes split scope so two contributors do not touch
the same file.

| Sub-lane | Paths | Scope |
| --- | --- | --- |
| Foundation and contracts | `Core/crates/core/**`, `Core/crates/contract/**`, `Core/crates/config/**`, `Core/crates/platform/**` | Encoding, envvars, secrets, shell AST, VCS, wire types, error codes, pricing book, schema and path roots, OS primitives. |
| Safety and permissions | `Core/crates/safety/**` | Path validation, shell AST rules, redaction, egress and redirect guards, permission decisions, sandbox seam. |
| State, session, agent loop | `Core/crates/state/**`, `Core/crates/session/**`, `Core/crates/agent/**` | Store and SQLite, checkpoints, memory, inbox, listings, turn control and steering, projection and fold, approval, cancellation, sink, stream. |
| Provider and tools | `Core/crates/provider/**`, `Core/crates/tools/**` | OpenAI-compatible client, SSE decode, usage normalization, typed error classification, tool ABI, registry, built-in tools. |
| Extensions | `Core/crates/ext/**` | MCP clients, plugins, skills, hooks, themes, Extension Protocol v2 surface. |
| Frontends and binaries | `Core/crates/tui/**`, `Core/crates/serve/**`, `Core/crates/acp/**`, `Core/crates/cli/**`, `Core/crates/assembly/**`, `Core/apps/**`, `GUI/apps/**` | Terminal, HTTP/SSE, ACP, CLI entry, composition root, the two shippable binaries. |
| Tooling and scripts | `xtask/**`, `scripts/**`, `.github/**` | Parity, dependency-direction, and lint gates; release and packaging helpers; CI workflows. |
| Desktop shell | `GUI/desktop-tauri/**` | Tauri shell, Vue SPA, port mirrors; own npm and Cargo root. |

## Documentation lanes

| Lane | Paths | Primary | Backup |
| --- | --- | --- | --- |
| General docs | `docs/contracts/**`, `docs/adr/**`, `docs/parity/**`, `docs/kernel-rs/**`, and other docs not listed below | `@SivanCola` | `@esengine` |
| Design and release docs | `docs/design/**`, `docs/ROADMAP.md`, `docs/MIGRATING.md`, `docs/STUDIO_*.md`, `docs/*_CONTRACT.md`, `docs/EXTENSION_*.md`, `docs/SUBAGENT_*.md`, `docs/TOOL_APPROVAL_MODES.md`, `docs/CAPABILITY_DIAGNOSTICS.md`, `docs/CHECKPOINTS.md`, `docs/SESSION_MEMORY_RETRIEVAL.md` | `@esengine` | `@SivanCola` |
| Public readme and security | `README.md`, `README.zh-CN.md`, `SECURITY.md` | `@SivanCola` | `@esengine` |
| Release artifacts | `release-notes/`, `.signpath/`, `release-studio-tauri.yml` | `@esengine` | `@SivanCola` |
| Standing instructions | `REASONIX.md`, `AGENTS.md`, `CLAUDE.md` | `@esengine` | `@SivanCola` |

Roots the restructure left in place — `workers/`, `npm/`, `tests/`,
`integrations/`, `evidence/`, `xtask/`, `scripts/`, `.github/`, `.reasonix/`,
`.cargo/`, `.githooks/` — carry one CODEOWNERS rule each. What lives in a root
and which pair answers for it is stated once, in
`docs/adr/0002-product-tree-layout.md`; the table here splits lanes *within* a
root and restates none of it.

## Collaboration rules

- **One file, one owner at a time.** Two contributors never edit the same file
  in parallel. A change that needs a second lane's file reports the contract
  it needs (type, surface, provide key); that lane's owner implements it.
- **Scope discipline.** Read across the tree; write only the lane's declared
  paths. A finished-but-out-of-scope change blocks rather than landing
  unrequested edits in another lane.
- **Conflict arbitration.** When two lanes disagree on a name or a semantic,
  the primary arbitrates and records the decision in the standing doc for the
  affected surface.
- **A red guard against code that looks right.** First question the guard,
  but fixing the guard means making the rule correct — never widening the
  recorded set to make the finding go away.
- **Verify with your own run.** Gate numbers come from a command the
  contributor runs, not from a self-report. Before retrying a failed task,
  check the filesystem for partial output it may have already written.
