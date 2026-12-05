<p align="center">
  <img src="docs/logo-ghost-wave-effect.svg" alt="Reasonix" width="360"/>
</p>

> [!NOTE]
> **DeepSeek-Reasonix-rs is a Rust + Vue + Tauri rewrite adapted from [DeepSeek-Reasonix](https://github.com/esengine/DeepSeek-Reasonix).** Reasonix is no longer maintained as of 2026-11-12 (final release v2.61.0, MIT-licensed); this rewrite carries it forward.

<p align="center">
  <strong>English</strong>
  &nbsp;·&nbsp;
  <a href="./README.zh-CN.md">简体中文</a>
  &nbsp;·&nbsp;
  <a href="./docs/GUIDE.md">Guide</a>
  &nbsp;·&nbsp;
  <a href="./docs/ACP.md">ACP</a>
  &nbsp;·&nbsp;
  <a href="./docs/EXTENSIONS.md">Extensions</a>
  &nbsp;·&nbsp;
  <a href="./docs/SPEC.md">Spec</a>
</p>

<p align="center"><strong>Open source · GPLv3 · runs on your computer, model
of your choice</strong></p> <h3 align="center">An open-source coding agent
for your terminal, desktop, browser, and any ACP host.</h3> <p
align="center">It reads your project, edits files and runs commands and
tests.

Have it ask before each step, or work on its own within limits you set.
Files its edit tools changed can be rewound. New here? Start with the Studio
desktop app.</p> <p align="center">Maintained by <strong>@1012905</strong>.

Adapted from Reasonix by <strong>Huahui Yu</strong>.</p>

<br/>

## What it is

Reasonix is an open-source AI coding assistant. The program runs on your computer; the AI model is a service you configure, which receives what it reads. You describe a task in plain language; it reads code, edits files and runs commands and tests inside the project folder you choose, and shows you each step.

You pick the model: a DeepSeek preset is built in, any OpenAI-compatible service is one config entry, and you pay the model provider directly.

## What you get

- **Read, edit, run.** It reads code, edits files and runs tests and commands, all inside your project folder.
- **Permission levels.** Have it ask every time, or let everyday actions run on their own; your forbid rules always hold. To see the approach first, use plan mode: it starts work only once you approve.
- **Rewind.** A file is saved before it changes, so you can rewind by conversation turn without touching your git history. Only files its edit tools changed are covered, not what a shell command did.

## 30-second start

Download, add a model key, open a project. New here? Start with the Studio desktop app.

> [!WARNING]
> The 0.9.0 binaries have been withdrawn; please use 0.10.0 or a later release.

1. Download and install the desktop app, Reasonix Studio, from this
   repository's [releases](https://github.com/1012905/DeepSeek-Reasonix-rs/releases?q=studio-v&expanded=true) — every `studio-v*` tag packages
   Studio and the `reasonix-rs` CLI. No tag in this repository yet?
   [Build from source](#build-from-source).
2. Open it and enter your model provider and key when asked.
3. Open your project folder and write what you want, for example "add retry on failure to the http client".
4. At the level you chose, it stops and asks before anything that needs your say-so. Allow it to continue, or refuse.

Prefer a terminal? The release archives carry the `reasonix-rs` CLI beside the Studio packages (or [build it from source](#cli)); run `reasonix-rs setup` to pick a model, then run `reasonix-rs`. See [Install](#install) and [Quick start](#quick-start).

## Four ways to use it

- **Desktop app (Studio).** A graphical app; the best place to start.
- **Terminal.** A full-screen text interface; `reasonix-rs run "task"` also works in scripts.
- **Browser.** `reasonix-rs web` opens a web interface on your own machine.
- **Editor.** No packaged editor extension ships with this 2.x line. Any editor or host that speaks ACP v1 (Agent Client Protocol) can connect to `reasonix-rs acp`; see [ACP editor integration](./docs/ACP.md).

All four are the same program underneath. What follows is for advanced users and contributors.

## Use it from DeepSeek Harness

DeepSeek Harness (`dsh`) can hand a task to Reasonix as a subagent over ACP. This repository publishes a plugin index for it:

1. Run `reasonix-rs setup` on the machine that runs `dsh`. In the DSH Web UI turn on Custom plugin markets (Plugins, More) and add this index in the Discover tab: `https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/studio/integrations/dsh-plugin/market-index.json`
2. Install "Reasonix subagent" from it.
3. Open the plugin's page and turn its switch on. While it is off the model has no `reasonix` tool and may run `reasonix -p` in its own shell, which looks like a delegation and is not one.

Setup details, the permission policy and limits are in [Using Reasonix from DeepSeek Harness](./docs/DSH.md).

## Versions

Reasonix ships on two lines. See the [version roadmap announcement](https://github.com/esengine/DeepSeek-Reasonix/discussions/10748) for the reasoning behind the split.

| Line | Branch | Status | Get it |
| --- | --- | --- | --- |
| **Reasonix 2.x** | `studio` (this branch) | Active development | [Studio releases](https://github.com/1012905/DeepSeek-Reasonix-rs/releases?q=studio-v&expanded=true) |
| **Reasonix 1.x** | [`main-v2`](https://github.com/esengine/DeepSeek-Reasonix/tree/main-v2) | Maintenance / stable | `npm i -g reasonix` · [desktop download](https://1012905.github.io/DeepSeek-Reasonix-rs/#install) |

- **Want something stable?** Stay on 1.x. It keeps receiving bug fixes,
  provider/API compatibility, updater and security fixes; its core architecture
  is no longer being extended.
- **Want the new architecture?** Use 2.x Reasonix Studio. It is still moving
  quickly; reports are welcome.

Valuable fixes, tests and behaviour from 1.x are reviewed one by one and ported
or reimplemented on 2.x where they fit the new architecture.

- [Moving from 1.x to 2.x](./docs/MIGRATION.md) (provided with 0.10.0): what the two lines share, and
  how to run both on one machine without losing sessions.
- [2.x roadmap](./docs/ROADMAP.md): what 2.x still has to deliver, how it ships,
  and the decisions still open.

## Features

Technical highlights for advanced users.

- **Config-driven.** Providers, the agent, enabled tools, and plugins are all
  declared in `reasonix.toml`. No hardcoded models.
- **Multi-model & composable.** DeepSeek ships as a preset; any
  OpenAI-compatible endpoint is a config entry, not new code. Optionally run
  two models together (executor + planner) in separate, cache-stable sessions.
- **Plugin-driven.** MCP servers contribute tools, prompts, and resources;
  Extension Protocol v2 sidecars can also intercept runtime events, contribute
  Providers and structured UI, and ship versioned plugin packages.
- **Cache-aware context maintenance.** Startup injects a small stable environment
  summary, stale tool output is snipped/pruned before summary compaction, and the
  built-in tool schema contract is documented for regression review.
- **Single-binary distribution.** The kernel builds to one `reasonix-rs` binary
  per supported target; release packaging for the six release triples lives in
  `scripts/`.

## Install

This branch is **Reasonix 2.x**. Its desktop app is Reasonix Studio; the CLI,
Studio, and ACP hosts all run the same local Reasonix engine.

### Reasonix Studio (2.x)

Download the package for your platform from the latest
[Studio release](https://github.com/1012905/DeepSeek-Reasonix-rs/releases?q=studio-v&expanded=true)
(tagged `studio-v0.*`; the current release is `studio-v0.10.0`):

| Platform | Package | Architecture |
| --- | --- | --- |
| macOS | `.dmg` or `.zip` | Apple Silicon (`arm64`) / Intel (`amd64`) |
| Windows | Installer `-installer.exe` or portable `.zip` | x64 |
| Linux | `.deb`, `.rpm`, or `.AppImage` (download only) | x64 (`amd64`) / ARM64 (`arm64`, aarch64) |

> [!NOTE]
> There is no automatic upgrade from 0.9.0 (including the upstream build): reinstall 0.10.0 and use the first-launch import wizard, or run `reasonix-rs import --from ~/.reasonix` to migrate your previous config and sessions.
>
> This release changes the user-facing identity: app identifier `io.github.1012905.reasonix-rs-studio`, install directory `%LOCALAPPDATA%\Programs\Reasonix Studio (Rust)`, data directory `~/.reasonix-rs`, CLI binary `reasonix-rs`.

0.10.0 is the current release; 0.9.0 was withdrawn. 0.3.0 still ships and is
the only manual bridge: install 0.3.0 first if you need a working build on the
old `~/.reasonix` layout, then install 0.10.0 over it — the bootstrap installer
handles the overwrite, keeps a backup, and deletes it once the new build starts.
The pipeline that produces these artifacts is
[documented](./docs/STUDIO_RELEASE.md).

Every package ships with a `.minisig` signature, and the release carries
`SHA256SUMS`. The Windows installer is not Authenticode-signed yet, so
SmartScreen warns about an unknown publisher — check the signature or the
checksum before running it. Once installed, Studio updates itself in place,
and automatic updates are on by default from 0.10.0.

The same release also carries the 2.x `reasonix-rs` CLI as archives for
`darwin|linux|windows × amd64|arm64`.

The npm and Homebrew channels still belong to the upstream 1.x line — this
repository's CLI ships as release archives and from source. Publishing to
npm or Homebrew from this line is gated behind `STUDIO_PUBLISHES_CLI` and
awaits its own endpoints (the npm `reasonix` name and the tap are
upstream's).

### Data directory and importing from an older install

This build keeps its data under `~/.reasonix-rs` on macOS/Linux and
`%APPDATA%\reasonix-rs` on Windows; it does not share the upstream
`~/.reasonix` root. To bring config, provider keys, sessions, MCP settings and
preferences over from an upstream or 0.9.0 install:

```sh
reasonix-rs import --from ~/.reasonix --dry-run   # preview, write nothing
reasonix-rs import --from ~/.reasonix             # copy into ~/.reasonix-rs
```

The importer copies only; the source directory is left intact. Full details,
the rollback-to-0.3.0 data note, and the directory map are in
[Migration](./docs/MIGRATION.md).

### Reasonix 1.x (upstream)

The 1.x line lives on the upstream repository; its channels install from
there on any supported platform, or Homebrew on macOS:

```sh
npm i -g reasonix                  # any OS; pulls the prebuilt native binary
brew install esengine/reasonix/reasonix   # macOS
```

The 1.x desktop app is on the
[download page for this repository](https://1012905.github.io/DeepSeek-Reasonix-rs/#install). Windows
installers are code-signed with a Certum code-signing certificate.

### VS Code extension: not supported on this line

No VS Code extension for this Rust 2.x line is shipped or validated in this
repository.

The Marketplace extension `SivanLiu.reasonix-agent`
([source](https://github.com/SivanCola/reasonix-vscode), v0.3.3) targets the
Reasonix 1.x (`main-v2`) Go kernel: its host test suite runs against a
main-v2-shaped fake ACP server, and its README directs users to the 1.x npm
CLI.

It is not a supported client for this build.

What was checked against this Rust backend:

- The extension repository's headless `smoke:acp` probe starts `reasonix-rs acp`
  and negotiates `initialize`, `session/new`, `session/list`, mode and
  config-option switches, and `session/close`/`delete` without a model call;
  it passes against the release binary.
- The extension-host path was **not** exercised here: webview chat, the
  unsaved-buffer filesystem overlay, VS Code terminals, approval cards,
  native session resume/reconnect, and the model/effort pickers.
- The extension's `test:vscode` suite downloads and launches a VS Code
  Electron host against the fake ACP server, so it neither runs on a headless
  gate nor drives this backend.

Alternatives:

- Use the terminal (`reasonix-rs`, `reasonix-rs run`), the Studio desktop app, or
  the browser UI (`reasonix-rs web`).
- Build your own ACP v1 client against `reasonix-rs acp` over stdio NDJSON; the
  wire surface is documented in [ACP](./docs/ACP.md).
- Delegate to Reasonix from DeepSeek Harness as a subagent over ACP
  ([DSH](./docs/DSH.md)).

### Build from source

Clone this repository; `studio` is its only line and builds 2.x (the upstream
1.x line lives on
[esengine/DeepSeek-Reasonix](https://github.com/esengine/DeepSeek-Reasonix)):

```sh
git clone https://github.com/1012905/DeepSeek-Reasonix-rs.git
cd DeepSeek-Reasonix-rs
```

#### CLI

The CLI build requires the pinned **Rust 1.99.1** toolchain
(`rust-toolchain.toml`; `rustup` downloads it on first build).

```sh
cargo build --workspace --release   # -> target/release/reasonix-rs(.exe)
```

The `reasonix-studio-host` binary builds from the same workspace:

```sh
cargo build -p reasonix-studio-host --release
```

#### Studio

Studio is the Tauri + Vue desktop app. It requires **Node 24+, pnpm 10 and a
stable Rust toolchain**; on Linux, cargo also needs the Tauri system libraries
(`libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`,
`librsvg2-dev`).

```sh
pnpm -C desktop-tauri tauri dev    # build and launch the app
pnpm -C desktop-tauri test          # frontend build + vitest wire-parity witness
cargo check --manifest-path desktop-tauri/src-tauri/Cargo.toml
```

Packaging is unsigned locally: `pnpm -C desktop-tauri tauri build` writes the
platform installers under `desktop-tauri/src-tauri/target/release/bundle/`.

## Quick start

### Reasonix Studio

Install and launch Studio, then connect a provider and model in the app. No CLI
setup is needed.

### CLI / TUI

```sh
reasonix-rs setup                      # configure a provider and model
reasonix-rs                            # start an interactive session
reasonix-rs run "implement the TODOs in main.go"
```

In an interactive session, run `/init` when you want Reasonix to create project
instructions.

For advanced CLI usage and configuration, see the **[CLI reference](./docs/CLI.md)**,
**[Guide](./docs/GUIDE.md)**, and
**[configuration paths](./docs/CONFIG_PATHS.md)**.

## Documentation

- **Getting started:** [Guide](./docs/GUIDE.md) · [CLI reference](./docs/CLI.md) ·
  [Configuration paths](./docs/CONFIG_PATHS.md) · [ACP editor integration](./docs/ACP.md) ·
  [Use from DeepSeek Harness](./docs/DSH.md)
- **Features & troubleshooting:** [Subagent profiles](./docs/SUBAGENT_PROFILES.md) ·
  [Context Engine v2](./docs/SESSION_MEMORY_RETRIEVAL.md) ·
  [Capability diagnostics](./docs/CAPABILITY_DIAGNOSTICS.md) ·
  [Recovery and updates](./docs/RECOVERY.md) ·
  [Checkpoints & rewind](./docs/CHECKPOINTS.md)
- **Agent presets:** [Session Agent compositions](./docs/AGENT_COMPOSITIONS.md)
- **Engineering & migration:** [Spec](./docs/SPEC.md) ·
  [Task contracts & pause policy](./docs/TASK_CONTRACT.md) ·
  [Tool contract](./docs/TOOL_CONTRACT.md) · [Moving from 1.x to 2.x](./docs/MIGRATION.md) ·
  [2.x roadmap](./docs/ROADMAP.md)
- **Extension development:** [Skills](./docs/SKILLS.md) · [Extensions](./docs/EXTENSIONS.md) ·
  [Plugin packages and Manifest v1](./docs/PLUGIN_PACKAGES.md) ·
  [Extension Protocol](./docs/EXTENSION_PROTOCOL.md)

## Star History

<a href="https://www.star-history.com/?repos=esengine%2FDeepSeek-Reasonix,1012905%2FDeepSeek-Reasonix-rs&type=date&legend=top-left">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/star-history/assets/star-history/star-history-dark.svg" />
   <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/star-history/assets/star-history/star-history-light.svg" />
   <img alt="Star History Chart" src="https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/star-history/assets/star-history/star-history-light.svg" />
 </picture>
</a>

<br/>

## Acknowledgments

A small list of folks whose work has shaped Reasonix the most — the current top
20 contributors by commit count. The full contributor graph is on
[GitHub](https://github.com/1012905/DeepSeek-Reasonix-rs/graphs/contributors?all=1).

<!-- reasonix-top-contributors:start -->
| Contributor | Contributor | Contributor | Contributor |
| --- | --- | --- | --- |
| [**SivanCola**](https://github.com/SivanCola) | [**KHG420**](https://github.com/KHG420) | [**ttmouse**](https://github.com/ttmouse) | [**chuiwenwei**](https://github.com/chuiwenwei) |
| [**lifu963**](https://github.com/lifu963) | [**XTLine**](https://github.com/XTLine) | [**HUQIANTAO**](https://github.com/HUQIANTAO) | [**xxoingr**](https://github.com/xxoingr) |
| [**Harbor404**](https://github.com/Harbor404) | [**GTC2080**](https://github.com/GTC2080) | [**mchenziyi**](https://github.com/mchenziyi) | [**Li-Charles-One**](https://github.com/Li-Charles-One) |
| [**light-front-theory**](https://github.com/light-front-theory) | [**imcreazy**](https://github.com/imcreazy) | [**eghrhegpe**](https://github.com/eghrhegpe) | [**noreply**](https://github.com/noreply) |
| [**par73e**](https://github.com/par73e) | [**Bernardxu123**](https://github.com/Bernardxu123) | [**lancy69**](https://github.com/lancy69) | [**Guan0923**](https://github.com/Guan0923) |
<!-- reasonix-top-contributors:end -->

Special thanks to [**Bernardxu123**](https://github.com/Bernardxu123) for designing the project logo and intro video.

<p align="center">
  <a href="https://github.com/1012905/DeepSeek-Reasonix-rs/graphs/contributors">
    <img src="https://contrib.rocks/image?repo=1012905/DeepSeek-Reasonix-rs&max=100&columns=12" alt="Contributors to 1012905/DeepSeek-Reasonix-rs" width="860"/>
  </a>
</p>

<br/>

---

<p align="center">
  <sub>GPL-3.0-only — see <a href="./LICENSE">LICENSE</a> and <a href="./NOTICE">NOTICE</a></sub>
  <br/>
  <sub>Built by the community at <a href="https://github.com/1012905/DeepSeek-Reasonix-rs/graphs/contributors">1012905/DeepSeek-Reasonix-rs</a></sub>
</p>
