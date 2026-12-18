---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-19
---

# ADR 0005 — Product trees are renamed to uppercase acronyms

- Status: accepted
- Date: 2026-12-19
- Supersedes: nothing. ADR 0002, 0003 and 0004 stand as written; this ADR
  records the change they could not have named.

## Context

ADR 0002 gave each product one root and named them `core/`, `gui/` and `tui/`.
Those names were lowercase because everything they were built beside was
lowercase — `crates/`, `apps/`, `desktop-tauri/` — and because no rule in this
repository said an acronym had to look like one.

The result reads badly where the trees are quoted in a path: the first segment
of `core/crates/tui` is a product, the second is a category, the third is a
crate, and all three carry the same visual weight. A reader places a path by
its first segment, which was ADR 0002's stated goal, and case was the cheapest
way to make that segment unmistakable.

`4d7ff5c267` moved the three roots. `c090a2ca60` retargeted every reference at
them, `e2d1e7ce09` closed the leftovers that pass missed. No record explained
the change until this one, which is itself the defect this ADR closes.

## Decision

The three product roots are `Core/`, `GUI/` and `TUI/`. Nothing else about a
path changes: the segments below the root keep their case, so the kernel crate
that was `core/crates/tui` is `Core/crates/tui` and not `Core/crates/TUI`.

A path is written at the case the index carries it in any file a program opens
— CI, build manifests, scripts, sources. A dated record keeps the case it was
written with. Those are two different duties, and only the first one follows
this rename.

## What the rename deliberately did not touch

Each of these is an identifier somebody outside this repository already holds.
Renaming one is a user-visible break that buys no readability.

| Kind | Names | Why it stays |
| --- | --- | --- |
| Tags | `studio-v1.0.0-alpha.7`, `tui-v1.0.0-alpha.1` | Published history; a renamed tag is a missing release. |
| CI artifacts | `tui-build-windows`, `tui-build-linux` | Consumed by name in download steps and by anyone reading a run. |
| npm packages | `reasonix-rs`, `reasonix-studio-tauri` | The registry name is the product's public identity. |
| Binaries and CLI | `reasonix-rs`, `reasonix-studio-host`, `reasonix-studio-bootstrap` | Command compatibility is a frozen contract, not a layout choice. |
| Crate names | `reasonix-*`, and every directory under `Core/crates/` | The dependency graph in ADR 0001 is expressed in these names. |
| Release note lines | `release-notes/tui/` | Keyed to the tag prefix, which did not move. |

## Why records keep the casing they were written with

`docs/adr/**`, `docs/audit/**`, `docs/parity/**`, `docs/decisions.md`,
`docs/migration-*.md`, `release-notes/**`, `evidence/**` and any quoted diff
hold the case their date carries. ADR 0002 asked for this of its own
predecessors in "Deliberately left holding the old paths": rewriting a record
edits the record rather than the repository.

The reason is not tidiness. `docs/parity/LEDGER.md` carries 960 `core/crates`
references that are the coordinates of measured behavior, and an ADR that
reports an earlier ADR can be checked only against what that earlier ADR
actually says. When `c090a2ca60` capitalised ADR 0003's sentence "ADR 0002
recorded `tui/` as a submodule", it did not update a name; it made a document
assert something another document never said. The frozen casing is what keeps
cross-references falsifiable.

## `core.autocrlf` is a config key, not a path

`c090a2ca60` swept `core.autocrlf=true` into `Core.autocrlf=true`, and
`bdf1ecc765` restored it. That is the shape of the hazard in one line: the
retarget pass cannot tell a path from an identifier that merely looks like one.

The key matters here because `.md` and `docs/` files live under the renamed
trees — the imported terminal tree carries both — and `core.autocrlf=true` on
this host together with `*.md text eol=lf` decides which bytes a re-checkout
yields. ADR 0004 draws the consequence: comparing re-checked-out files against
stored blobs requires `--no-filters`, because the filters are what differ.

## The Windows `core.ignorecase=true` hazard

This host reports `core.ignorecase=true`. A lowercase path therefore still
stats after the index has moved: `fs.existsSync("core")` answers yes while
`git ls-files -- 'core/*'` returns no entry at all. Every existence check on
this machine agrees with the stale case, so no check written that way can prove
the rename.

Correctness is proven against the index, which is what a fresh case-sensitive
checkout matches. `scripts/tree-case-gate.test.mjs` does exactly this: it reads
`git ls-files`, collects the directories and files it reports, and fails any
path literal in a runnable file that does not resolve at the index's exact case.
It scans the files a program opens and deliberately not the prose it quotes, so
frozen history keeps its case without weakening the guarantee on live code.

## Consequences

- The tree states a case rule, and this ADR is where that rule lives. A future
  move of a product root needs the same two parts: the retarget commit, and a
  record naming what moved and what was held.
- ADR 0002, 0003 and 0004 now read as the dated records they are. A reader who
  wants today's paths gets them here and from `REASONIX.md`; a reader who wants
  to know what a past decision said gets the truth.
- `docs/` prose is outside the gate's universe on purpose, so the casing rule is
  enforced by review. `REASONIX.md` carries the pointer so the rule and its
  enforcer are read together.
- Nothing about an installed or published artifact changes. A user of the
  terminal or desktop line cannot observe this ADR.
