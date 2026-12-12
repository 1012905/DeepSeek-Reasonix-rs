---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-12
---

# Reasonix TUI distribution

## Purpose

`tui/` is an ordinary directory of this repository. It holds the unpacked
ReasonixTUI v0.1.3 Windows distribution: prebuilt executables, two launch
scripts, configuration examples, and a bundled Windows Terminal under `t/`.

Until ADR 0003 this path was a git submodule pinned to the terminal product's
own repository, `https://gitee.com/rikkarikka/rikka-tui.git` at commit
`f64c42febd89c7384e0d15e94c4d6b2a4e7e7c74`. The gitlink and `.gitmodules` are
gone, and nothing here fetches that upstream any more.

## Reference

| Fact | Value |
| --- | --- |
| Path | `tui/` |
| Source | `ReasonixTUI_v0.1.3.zip`, unpacked verbatim |
| Size | 70 files, about 146 MB |
| Kernel binaries | `reasonix-rs.exe`, `reasonix-studio-host.exe` |
| Terminal product | `agent-tui.exe`, `reasonix-adapter.exe`, built upstream |
| Other binaries | `acp2rsjp.exe`, `switch-model.exe`; no source for either lives here |
| Launchers | two `.cmd` scripts, one per launch mode |
| Configuration examples | `.env.example`, `config.toml.example`, `reasonix-rs.toml` |
| Bundled terminal | `t/`, Microsoft Windows Terminal, with its own `t/NOTICE.html` |

## Boundaries

1. Nothing here builds `tui/`. It is not a Cargo workspace member, no kernel
   crate reads it, and every binary in it was built elsewhere.
2. No gate scans `tui/`. `cargo xtask deps --check`, `cargo xtask lint` and
   `deny.toml` all scope to the kernel workspace; the lint rules that read
   file contents match source extensions only.
3. `core/crates/tui` (`reasonix-tui`) is a different thing: the kernel's own
   terminal frontend. Nothing under `tui/` fills it.
4. The distribution is Windows-only. Its `.exe` files and its bundled terminal
   do not run on macOS or Linux.
