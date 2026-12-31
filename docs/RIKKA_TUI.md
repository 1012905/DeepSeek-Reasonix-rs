---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-30
---

# Reasonix TUI: the terminal the installer stages

## Purpose

`TUI/` holds two text files and no binary. The terminal is built upstream at
`https://gitee.com/rikkarikka/rikka-tui` (MIT), and the Studio Windows installer
downloads the release pinned in `TUI/bundle.json`, verifies every byte against
that pin, and stages it beside the host. ADR 0003 vendored an unpacked
distribution into this directory and ADR 0004 imported the product's source
beside it. ADR 0010 supersedes both, and carries the measurements behind the pin.

The terminal frontend and the desktop frontend are two independent interaction
sets over one kernel. Neither is a layer of the other; each reaches the kernel
and neither reaches the other. `GUI/` is the desktop set, `Core/` is the kernel.
`Core/crates/tui` (`reasonix-tui`) is a third thing — the kernel's own terminal
frontend — and nothing under `TUI/` fills it.

## Reference

### What the tree holds

| Fact | Value |
| --- | --- |
| `TUI/startup.toml` | the launch groups staged into the package, 380 bytes |
| `TUI/bundle.json` | the pin: version, url, `size_bytes`, `sha256_zip`, `sha256_exe`, `measured_on` |
| Binaries | none, so `.gitignore`'s global `*.exe` rule covers this directory again |
| Line endings | `.gitattributes` keeps `TUI/** -text`, so the two files stay as committed |

### The pin

`TUI/bundle.json` is the only place a terminal release is named, and the staging
step reads every field from it. It refuses a field that is absent and a url that
does not carry the pinned version, then downloads to a scratch directory, compares
the byte count and the archive digest, expands, and compares the `agent-tui.exe`
digest — all before anything is written under `src-tauri/bin/rikkatui`. Any
mismatch ends the leg with nothing staged.

Re-pinning is: fetch the new tag's asset, hash the archive and the executable
inside it, write the six fields, and let the leg prove the bytes again. A digest
is measured from what the server sends, never copied from a release page.

For `v1.0.0-rc.1` the same tag also serves
`agent-tui-release-x86_64-pc-windows-msvc.E.zip` at 57,171,486 bytes, a different
payload that is not the pin. The source archives the release page lists beside it
do not resolve to a downloadable asset, and no Linux binary archive exists, so
this repository pins one Windows payload and nothing else.

### What the staged tree holds

| Path under `bin/rikkatui/` | What it is |
| --- | --- |
| `rstui.exe` | upstream's `agent-tui.exe` (20,708,864 bytes), renamed while staging |
| `startup.toml` | this repository's file, replacing the archive's own 1,072-byte one |
| `adapters/reasonix/` | `reasonix-adapter.exe`, and a `reasonix-studio-host.exe` upstream ships |
| `adapters/acp2rsjp/` | `acp2rsjp.exe` with two profile TOMLs |
| `adapters/opencode/`, `adapters/zcode/` | Node adapters with their dependencies |
| `adapters/raccoon/` | `raccoon-adapter.exe` |
| `LICENSE`, `THIRD_PARTY_LICENSES.md` | upstream's licence text, 1,062 and 636 bytes |

`GUI/desktop-tauri/src-tauri/tauri.conf.json` lifts `bin/` into the package as a
resource, so the staged tree is what a running install reads.
`docs/TUI_QUICKSTART.md` is the page a user follows.

### The release line

| Fact | Value |
| --- | --- |
| Upstream | tags `v<version>` on its own repository and publishes the pinned asset there |
| This repository | `tui-v*` tags and `release-notes/tui/` are history; nothing here builds a terminal |
| Gate | `cargo xtask release` finds no manifest under `TUI/`, so it reports the line absent and checks nothing |
| CI | the terminal's own checks and its build leg left with the source they ran over |

## Boundaries

1. Nothing here builds `TUI/`. No kernel crate reads it, and every binary the
   installer stages was built upstream.
2. The staged tree is not a workspace member. `cargo metadata --no-deps` at the
   repository root returns the same kernel packages with or without `TUI/` on
   disk, and `cargo xtask deps --check` and `deny.toml` never reach it.
3. `cargo xtask lint` still names the imported tree in `FOREIGN_TREES` and matches
   nothing with it; ADR 0010 records why the carve-out stays rather than being
   edited into silence.
4. The downloaded archive is untrusted input. The leg hashes, moves and renames;
   it never runs what it fetched, and the first execution of `rstui.exe` is the
   user's, through the Studio PATH switch or a shell.
5. Windows is the only staged target: the step is gated on the Windows matrix
   entry, so a macOS or Linux install carries an empty `bin/` as it did before.
6. The archive ships a Studio host of upstream's own build under
   `adapters/reasonix/`, next to the host this installer lays down. Which of the
   two a launch reaches is `TUI/startup.toml`'s wording, and ADR 0010 names the
   duplicate as an open item rather than a solved one.
