---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-20
---

# Reasonix TUI distribution and source

## Purpose

`TUI/` is an ordinary directory of this repository and holds the terminal
interaction set in two forms. `TUI/` itself is the unpacked ReasonixTUI v0.1.3
Windows distribution: prebuilt executables, two launch scripts, configuration
examples, and a bundled Windows Terminal under `t/`. `TUI/rikka/` is that
product's own source, imported as an independent Cargo workspace.

The terminal frontend and the desktop frontend are two independent interaction
sets over one kernel. Neither is a layer of the other; each reaches the kernel
and neither reaches the other. `GUI/` is the desktop set, `Core/` is the kernel.

Until ADR 0003 this path was a git submodule pinned to the terminal product's
own repository, `https://gitee.com/rikkarikka/rikka-tui.git` at commit
`f64c42febd89c7384e0d15e94c4d6b2a4e7e7c74`. The gitlink and `.gitmodules` are
gone. ADR 0004 records the source import in place of that submodule: the tree is
now here as files, still without upstream history.

## Reference

### The vendored distribution (`TUI/`)

| Fact | Value |
| --- | --- |
| Path | `TUI/` |
| Source | `ReasonixTUI_v0.1.3.zip`, unpacked verbatim |
| Size | 70 files, about 146 MB |
| Kernel binaries | `reasonix-rs.exe`, `reasonix-studio-host.exe` |
| Terminal product | `agent-tui.exe`, `reasonix-adapter.exe`, built upstream |
| Other binaries | `acp2rsjp.exe`, `switch-model.exe`; no source for either lives at `TUI/` |
| Launchers | two `.cmd` scripts, one per launch mode |
| Configuration examples | `.env.example`, `config.toml.example`, `reasonix-rs.toml` |
| Bundled terminal | `t/`, Microsoft Windows Terminal, with its own `t/NOTICE.html` |

### The imported source (`TUI/rikka/`)

| Fact | Value |
| --- | --- |
| Path | `TUI/rikka/` |
| Upstream | `https://gitee.com/rikkarikka/rikka-tui`, public, MIT, Rust |
| Pin | commit `6151e4ce07d16e712e8d072c326091e1dd4ea16a`, 2026-12-17 |
| Shape | snapshot import, no upstream history, no submodule, no remote |
| Size | 1475 files, 12,575,094 bytes, every blob equal to the upstream SHA-1 |
| Workspace | `[workspace] resolver = "3"`, 21 members under `crates/`, `exclude = ["adapters"]` |
| Edition | `edition = "2024"`, `rust-version = "1.92"`, `license = "MIT"` |
| Version line | `[workspace.package] version = "1.0.0-alpha.1"`; the kernel and desktop line is `1.0.0-alpha.6` |
| Sub-workspaces | `adapters/` and the `tools/` trees keep their own manifests and lock files, unversioned here |
| Licence | `TUI/rikka/LICENSE`, upstream's MIT text as shipped; attribution in `NOTICE` |

### The release line (`tui-v*`)

| Fact | Value |
| --- | --- |
| Tag | `tui-v<version>`, opened by `tui-v1.0.0-alpha.1` |
| Notes | `release-notes/tui/<version>.md`, one file per release |
| Gate | `cargo xtask release` holds this line's manifest and note beside the three `GUI/desktop-tauri` mirrors |
| CI | `.github/workflows/tui.yml` on `TUI/rikka/**` changes: fmt, clippy, tests, the imported tree's own xtask gates, `agent-tui --smoke`, and the three adapters |
| Build | `.github/workflows/release-tui.yml` on tag: `x86_64-pc-windows-msvc` (static CRT) and `x86_64-unknown-linux-gnu` |
| Assets | `RikkaTUI-<version>-<target>.zip` / `.tar.gz` with a `.sha256` sidecar, assembled by `scripts/tui-dist.py`; `docs/TUI_QUICKSTART.md` is the copy of the steps a user reads, and the release page links it. Each archive carries it at its root as `TUI_QUICKSTART.md`, so the instructions reach the user who extracted it rather than only the one who read the page |
| Staged binary | `scripts/tui-dist.py` writes the cargo output `agent-tui[.exe]` into the archive root as `rikka-tui[.exe]`. The crate keeps its upstream name: `TUI/rikka/` is a verbatim import (ADR 0004), so the packaging step is the only rename point, and `--version`, `--help` and the data root still read `agent-tui` |
| Contents gate | `scripts/check-tui-archive.py` runs on the build leg and fails an archive that lacks the binary, `startup.toml`, the usage file or any adapter at the path `startup.toml` names; `scripts/tui-dist.test.mjs` pins the same expectations from the staging side |
| No bare exe | The pipeline publishes no standalone `rikka-tui.exe`: each shipped profile resolves its adapter payload through `${RIKKA_TUI_EXE_DIR}` — the executable's own directory — and the archive's `startup.toml` sits there too. Run the exe alone and the shipped groups are gone, so what starts is whatever `startup.toml` the launch directory or the data root happens to supply, or usage and an exit |
| No catalog | The terminal frontend has no self-updating client, so the release page is the channel and the sidecar is the integrity check; `latest.json` stays a Studio asset |
| No PGO | Upstream's release recipe trains a profile by driving an interactive terminal; this pipeline ships the uninstrumented release build instead |

## Boundaries

1. Nothing here builds `TUI/`. Neither the distribution nor `TUI/rikka/` is a
   Cargo workspace member of the kernel, no kernel crate reads either, and every
   binary in the distribution was built elsewhere.
2. `cargo metadata --no-deps` at the repository root returns the same 21 kernel
   packages with `TUI/rikka/` on disk as without it, so `TUI/rikka/` cannot enter
   the kernel `Cargo.lock`. `cargo xtask deps --check` and `deny.toml` scope to
   the kernel workspace and never reach it.
3. `cargo xtask lint` is the exception and is recorded rather than hidden: it
   walks tracked paths by extension, so it would read imported `.md` and `.ts`
   files. `TUI/rikka/` is therefore named in `FOREIGN_TREES` in
   `xtask/src/lint/rules.rs` and leaves the lint universe; ADR 0004 carries the
   measured counts behind that decision.
4. `Core/crates/tui` (`reasonix-tui`) is a different thing: the kernel's own
   terminal frontend. Nothing under `TUI/` fills it, and `TUI/rikka/` does not
   depend on it.
5. The distribution is Windows-only. Its `.exe` files and its bundled terminal do
   not run on macOS or Linux. `TUI/rikka/` is source and is not limited that way.
6. The import is verbatim, so the tree carries what upstream carries, including
   upstream's `.gitattributes`, `.gitignore` and four `.github/workflows/*.yml`
   files. Those workflows are inert here: GitHub reads workflows only from the
   repository root. Upstream's `.gitattributes` governs line endings under
   `TUI/rikka/` — see ADR 0004.
7. Re-pinning is a future import of a new upstream commit, not
   `git submodule update`. `docs/adr/0004-tui-source-import.md` is the record.
