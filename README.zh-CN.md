<p align="center">
  <img src="docs/logo-ghost-wave-effect.svg" alt="Reasonix" width="360"/>
</p>

> [!NOTE]
> **本仓库 DeepSeek-Reasonix-rs 改自 [DeepSeek-Reasonix](https://github.com/esengine/DeepSeek-Reasonix)，是它的 Rust + Vue + Tauri 重写。** Reasonix 已于 2026-11-12 起停止维护（最后版本 v2.61.0，MIT 协议）；本项目在其基础上继续。

<p align="center">
  <a href="./README.md">English</a>
  &nbsp;·&nbsp;
  <strong>简体中文</strong>
  &nbsp;·&nbsp;
  <a href="./docs/GUIDE.zh-CN.md">指南</a>
  &nbsp;·&nbsp;
  <a href="./docs/ACP.md">ACP</a>
  &nbsp;·&nbsp;
  <a href="./docs/EXTENSIONS.md">扩展开发</a>
  &nbsp;·&nbsp;
  <a href="./docs/SPEC.md">规格</a>
</p>

<p align="center"><strong>开源 · GPLv3 · 程序跑在你电脑上，模型自选</strong></p>
<h3 align="center">可在终端、桌面、浏览器以及任意 ACP 宿主中使用的 AI 编程助手。</h3>
<p align="center">它会读你的项目、改文件、跑命令和测试。每一步先问你，或在你划定的范围内自己做，由你选；它用编辑工具改过的文件可以退回去。第一次用，从桌面应用 Studio 开始。</p>
<p align="center">维护者：<strong>@1012905</strong>，改自 Huahui Yu 的 Reasonix。</p>

## 它是什么

Reasonix 是一个开源的 AI 编程助手。程序跑在你的电脑上；AI 模型是你自己配置的服务，它读到的内容会发给这个服务。你用大白话描述任务，它在你选的项目文件夹里读代码、改文件、跑命令和测试，每一步都摆给你看。

模型你自己选：内置 DeepSeek 预设，其他兼容 OpenAI 接口的服务填一条配置就行，费用直接付给模型服务商。

## 你能得到什么

- **读、改、跑**：读你的项目、改文件、跑测试和命令，都在你选的项目文件夹里。
- **权限分档**：每次都问你，或让日常操作自动放行；你设的禁止规则始终有效。想先看方案，就开计划模式，批准后它才动手。
- **可回退**：改文件前先存快照，按对话轮次回退，不碰 git 历史。只覆盖编辑工具改的文件，命令行命令造成的改动不在内。

## 30 秒上手

下载、填模型密钥、打开项目。第一次用，从桌面应用 Studio 开始。

> [!WARNING]
> 0.9.0 二进制已撤包，请使用 1.0.0-alpha.4 或更高版本。

1. 从本仓库的[发布页](https://github.com/1012905/DeepSeek-Reasonix-rs/releases?q=Reasonix+Studio)下载并安装桌面应用 Reasonix Studio。发布流水线会在每个 `studio-v*` 标签上同时打包 Studio 与 `reasonix-rs` CLI；当前版本是 1.0.0-alpha.8。
2. 打开应用，按提示填入模型服务商和密钥。
3. 打开你的项目文件夹，写下想做的事，例如“给 http 客户端加上失败重试”。
4. 按你选的档位，该问你的操作它会先停下来问；同意就继续，不同意就拒绝。

更喜欢终端的话，发布归档里带有 `reasonix-rs` CLI（见[安装](#安装)），也可以[从源码构建](#cli)；运行 `reasonix-rs setup` 配好模型，再运行 `reasonix-rs` 即可。详见[快速开始](#快速开始)。

## 四种用法

- **桌面应用（Studio）**：图形界面，适合第一次使用。
- **终端**：全屏文字界面，也能用 `reasonix-rs run "任务"` 在脚本里运行。
- **浏览器**：`reasonix-rs web` 在本机打开网页界面。
- **编辑器**：本 2.x 分支不附带任何打包好的编辑器扩展。任何支持 ACP v1（Agent Client Protocol）的编辑器或宿主都可连接 `reasonix-rs acp`，见 [ACP 编辑器接入](./docs/ACP.md)。

四种用法背后是同一套程序。下面的内容写给进阶用户和贡献者。

## 在 DeepSeek Harness 里使用

DeepSeek Harness（`dsh`）可以通过 ACP 把任务交给 Reasonix 作为子智能体去做。插件索引就在本仓库里，由默认分支提供：

1. 在运行 `dsh` 的机器上先运行 `reasonix-rs setup`。在 DSH 网页界面打开“自定义插件市场”（插件，更多），再到 Discover 页添加这个索引：`https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/main/integrations/dsh-plugin/market-index.json`
2. 从中安装“Reasonix subagent”。
3. 打开这个插件的页面，把它的开关打开。关着的时候模型没有 `reasonix` 工具，可能改在自己的 shell 里直接运行 `reasonix -p`，看起来像委派，其实不是。

配置细节、权限策略和限制见 [在 DeepSeek Harness 中使用 Reasonix](./docs/DSH.md)。

## 版本

Reasonix 分为两条版本线，调整的原因见[版本路线公告](https://github.com/esengine/DeepSeek-Reasonix/discussions/10748)。

| 版本线 | 分支 | 状态 | 获取方式 |
| --- | --- | --- | --- |
| **Reasonix 2.x** | `studio`（当前分支） | 活跃开发 | [Studio 发布页](https://github.com/1012905/DeepSeek-Reasonix-rs/releases?q=Reasonix+Studio) |
| **Reasonix 1.x** | [`main-v2`](https://github.com/esengine/DeepSeek-Reasonix/tree/main-v2) | 维护 / 稳定 | `npm i -g reasonix` · [桌面端下载](https://1012905.github.io/DeepSeek-Reasonix-rs/#install) |

- **想要稳定**：继续使用 1.x。它会持续收到 Bug 修复、Provider / API 兼容、
  更新器和安全修复，但不再扩展核心架构。
- **想体验新架构**：使用 2.x Reasonix Studio。它仍在快速迭代，欢迎反馈问题。

1.x 中有价值的修复、测试和行为会逐项 review，适合新架构的会迁移或重新实现到 2.x。

- [从 1.x 迁移到 2.x](./docs/MIGRATION.md)（随 1.0.0 提供，英文）：两条线共用哪些数据，以及如何在同一台
  机器上同时使用而不丢会话。
- [2.x 路线图](./docs/ROADMAP.md)（英文）：2.x 还要交付什么、如何发布、哪些决定尚未做出。

## 特性

以下是写给进阶用户的技术要点。

- **配置驱动**：provider、agent、启用的工具、插件全部在 `reasonix.toml` 中声明，
  内核无硬编码模型。
- **多模型 · 可组合**：DeepSeek 作为预设内置；任何 OpenAI 兼容
  端点都只是一条配置。可选让两个模型协同（执行器 + 规划器），各自独立、缓存稳定的 session。
- **插件驱动**：MCP server 提供工具、提示词和资源；Extension Protocol v1
  Sidecar 还可以拦截运行时事件、提供 Provider 与结构化 UI，并通过版本化插件包分发。
- **缓存友好的上下文维护**：启动时注入稳定的环境摘要；旧工具输出会先 snip/prune，
  再进入摘要 compaction；内置工具 schema 合约有文档和回归测试保护。
- **零摩擦分发**：`CGO_ENABLED=0` 单二进制；一条命令交叉编译到六个目标平台。
  产物是完全自包含的静态二进制——目标机器上除二进制本身外无需安装任何东西。

## 安装

当前分支是 **Reasonix 2.x**，桌面端是 Reasonix Studio；CLI、Studio 和 ACP 宿主
都运行同一套本地 Reasonix 引擎。

### Reasonix Studio（2.x）

从最新的 [Studio 发布](https://github.com/1012905/DeepSeek-Reasonix-rs/releases?q=Reasonix+Studio)
下载对应平台的安装包（标签为 `studio-v*`；`-alpha.N` 等候选版本标为预发布）：

| 平台 | 安装包 | 架构 |
| --- | --- | --- |
| macOS | `.dmg` 或 `.zip` | Apple Silicon（`arm64`）/ Intel（`amd64`） |
| Windows | 安装器 `-installer.exe` 或便携 `.zip` | x64 |
| Linux | `.deb`、`.rpm` 或 `.AppImage`（只提供下载） | x64（`amd64`）/ ARM64（`arm64`，aarch64） |

> [!NOTE]
> 从 0.9.0（含上游原版）无法自动升级：请重装 1.0.0-alpha.4，首次启动走导入向导，或运行 `reasonix-rs import --from ~/.reasonix` 迁移旧配置与会话。
>
> 本版用户态身份已变更：identifier `io.github.1012905.reasonix-rs-studio`，安装目录 `%LOCALAPPDATA%\Reasonix Studio (Rust)`，数据目录 `~/.reasonix-rs`，CLI 二进制 `reasonix-rs`。

当前发布标签为 `studio-v1.0.0-alpha.8`；在标签尚未打出前请[从源码构建](#从源码构建)；产出
这些产物的流水线已在[文档](./docs/STUDIO_RELEASE.md)中说明。

每个安装包都附带 `.minisig` 签名，发布页另有 `SHA256SUMS`。安装后 Studio 会在
应用内自行更新。

同一个发布页也提供 2.x 的 `reasonix-rs` CLI 归档（`darwin|linux|windows × amd64|arm64`）。npm 与 Homebrew 渠道仍属上游 1.x 线——本仓库的 CLI 以发布归档和源码分发；从本线发布到 npm/Homebrew 由 `STUDIO_PUBLISHES_CLI` 门控，等待自有端点（npm 包名与 tap 均属上游）。

### 数据目录与从旧版本导入

本构建的数据目录在 macOS/Linux 为 `~/.reasonix-rs`，Windows 为
`%USERPROFILE%\.reasonix-rs`；不与上游 `~/.reasonix` 共用。要把上游或 0.9.0 安装里的
配置、provider 密钥、会话、MCP 设置和偏好迁过来：

```sh
reasonix-rs import --from ~/.reasonix --dry-run   # 预演，不写入
reasonix-rs import --from ~/.reasonix             # 复制到 ~/.reasonix-rs
```

导入只做复制，源目录保持不动。完整说明、回退到 0.3.0 的数据注意事项与目录对照见
[迁移说明](./docs/MIGRATION.md)。

### Reasonix 1.x（上游）

1.x 线位于上游仓库；其渠道从上游安装，任意支持的平台可用 npm，macOS 可用 Homebrew：

```sh
npm i -g reasonix                  # 任意系统;自动拉取对应平台的原生二进制
brew install esengine/reasonix/reasonix   # macOS
```

1.x 桌面端请前往[本仓库站点下载页](https://1012905.github.io/DeepSeek-Reasonix-rs/#install)。
Windows 安装器使用 Certum 代码签名证书签名。

### VS Code 扩展：本分支暂不支持

本仓库没有为这个 Rust 2.x 分支打包或验证任何 VS Code 扩展。Marketplace 上的
`SivanLiu.reasonix-agent`（[源码](https://github.com/SivanCola/reasonix-vscode)，
v0.3.3）面向 Reasonix 1.x（`main-v2`）Go 内核：它的宿主测试套件跑在一个
1.x 形态的假冒 ACP 服务器上，README 也引导用户安装 1.x npm CLI。

它不是本构建的受支持客户端。

对本 Rust 后端已验证的部分：

- 扩展仓库的无头 `smoke:acp` 探针会启动 `reasonix-rs acp`，完成
  `initialize`、`session/new`、`session/list`、模式与配置项切换、
  `session/close`/`delete` 协商，不发起模型调用；对 release 二进制通过。
- 扩展宿主路径**未**在本机验证：Webview 聊天、未保存缓冲的文件覆盖、
  VS Code 终端、审批卡片、原生会话恢复/重连、模型/力度选择器。扩展的
  `test:vscode` 会下载并启动 VS Code Electron 宿主，对接假冒 ACP 服务器，
  既不能在无头门禁里运行，也不会驱动本后端。

替代方案：

- 使用终端（`reasonix-rs`、`reasonix-rs run`）、Studio 桌面应用或浏览器界面
  （`reasonix-rs web`）。
- 自行基于 `reasonix-rs acp` 编写 ACP v1 客户端，走 stdio NDJSON；线路协议见
  [ACP](./docs/ACP.md)。
- 通过 DeepSeek Harness 以子智能体身份经 ACP 委派给 Reasonix
  （[DSH](./docs/DSH.md)）。

### 从源码构建

克隆本仓库；`studio` 是其唯一分支并构建 2.x（上游 1.x 线位于
[esengine/DeepSeek-Reasonix](https://github.com/esengine/DeepSeek-Reasonix)）：

```sh
git clone https://github.com/1012905/DeepSeek-Reasonix-rs.git
cd DeepSeek-Reasonix-rs
```

#### CLI

CLI 是 `Core/apps/reasonix` 里的 Rust 二进制，构建需要 `rust-toolchain.toml`
固定的 **Rust 1.99.1**（`rustup` 在首次构建时自动下载它）。

```sh
cargo install --path Core/apps/reasonix   # -> reasonix-rs(.exe)
cargo build -p reasonix-studio-host --release
```

安装后 `reasonix-rs serve` 启动 loopback HTTP/SSE 后端；`reasonix-rs` 不带参数
进入交互式会话，子命令见[下文](#快速开始)。

#### Studio

Studio 是 `GUI/desktop-tauri/` 里的 Tauri + Vue 桌面应用，有自己的 npm 根；
需要 **Node 24+ 与 pnpm 10**（`npm install -g pnpm@10`）以及稳定版 Rust 工具链。

```sh
pnpm -C GUI/desktop-tauri tauri dev   # 构建并启动应用（等价于 make studio）
pnpm -C GUI/desktop-tauri test        # 前端构建 + vitest wire 对齐见证
```

各平台的 webview 依赖和 Linux 构建标签见 [Studio 构建指南](./README.md#studio)。

#### Studio Tauri 外壳（GUI/desktop-tauri）

Tauri 外壳是目标桌面技术栈（Rust + Vue），过渡期与 Electron 外壳并存。需要
Node 24+、pnpm 10 与稳定版 Rust 工具链；Linux 上 cargo 还需要 Tauri 系统库
（`libwebkit2gtk-4.1-dev`、`libgtk-3-dev`、`libayatana-appindicator3-dev`、
`librsvg2-dev`）。

```sh
make studio-tauri-test            # 前端构建 + vitest wire 对齐见证
make studio-tauri-check           # Rust 外壳的 cargo check
```

## 快速开始

### Reasonix Studio

安装并启动 Studio，然后在应用内连接 provider 和模型即可使用，无需配置 CLI。

### CLI / TUI

```sh
reasonix-rs setup                      # 配置 provider 和模型
reasonix-rs                            # 启动交互式会话
reasonix-rs run "把 main.go 里的 TODO 实现掉"
```

需要项目指令时，可在交互式会话中运行 `/init`。

CLI 进阶用法和详细配置见 **[CLI 命令参考](./docs/CLI.zh-CN.md)**、
**[指南](./docs/GUIDE.zh-CN.md)** 和
**[配置路径](./docs/CONFIG_PATHS.md)**。

## 文档

- **开始使用：** [指南](./docs/GUIDE.zh-CN.md) ·
  [CLI 命令参考](./docs/CLI.zh-CN.md) · [配置路径](./docs/CONFIG_PATHS.md) ·
  [ACP 编辑器接入](./docs/ACP.md) · [在 DeepSeek Harness 中使用](./docs/DSH.md)
- **功能与排障：** [子智能体 Profile](./docs/SUBAGENT_PROFILES.md) ·
  [Context Engine v2](./docs/SESSION_MEMORY_RETRIEVAL.md) ·
  [能力诊断](./docs/CAPABILITY_DIAGNOSTICS.md) ·
  [恢复与安全模式](./docs/RECOVERY.md) ·
  [Checkpoints 与 rewind](./docs/CHECKPOINTS.md)
- **Agent 预设：** [会话级组合](./docs/AGENT_COMPOSITIONS.zh.md)
- **工程与迁移：** [规格](./docs/SPEC.md) ·
  [任务合约与暂停策略](./docs/TASK_CONTRACT.md) ·
  [工具合约](./docs/TOOL_CONTRACT.md) ·
  [从 1.x 迁移到 2.x](./docs/MIGRATION.md) ·
  [2.x 路线图](./docs/ROADMAP.md)
- **扩展开发：** [扩展概览](./docs/EXTENSIONS.md) ·
  [插件包与 Manifest v1](./docs/PLUGIN_PACKAGES.md) ·
  [Extension Protocol](./docs/EXTENSION_PROTOCOL.md)

## Star 趋势

<a href="https://www.star-history.com/?repos=esengine%2FDeepSeek-Reasonix,1012905%2FDeepSeek-Reasonix-rs&type=date&legend=top-left">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/star-history/assets/star-history/star-history-dark.svg" />
   <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/star-history/assets/star-history/star-history-light.svg" />
   <img alt="Star History Chart" src="https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/star-history/assets/star-history/star-history-light.svg" />
 </picture>
</a>

<br/>

## 致谢

下面这些朋友的工作塑造了 Reasonix 今天的样子 —— 当前按 commit 数统计的前 20 名贡献者。
完整贡献者列表在
[GitHub](https://github.com/1012905/DeepSeek-Reasonix-rs/graphs/contributors?all=1)。

<!-- reasonix-top-contributors:start -->
| Contributor | Contributor | Contributor | Contributor |
| --- | --- | --- | --- |
| [**SivanCola**](https://github.com/SivanCola) | [**KHG420**](https://github.com/KHG420) | [**chuiwenwei**](https://github.com/chuiwenwei) | [**ttmouse**](https://github.com/ttmouse) |
| [**lifu963**](https://github.com/lifu963) | [**XTLine**](https://github.com/XTLine) | [**HUQIANTAO**](https://github.com/HUQIANTAO) | [**xxoingr**](https://github.com/xxoingr) |
| [**Harbor404**](https://github.com/Harbor404) | [**GTC2080**](https://github.com/GTC2080) | [**mchenziyi**](https://github.com/mchenziyi) | [**Li-Charles-One**](https://github.com/Li-Charles-One) |
| [**light-front-theory**](https://github.com/light-front-theory) | [**imcreazy**](https://github.com/imcreazy) | [**lancy69**](https://github.com/lancy69) | [**eghrhegpe**](https://github.com/eghrhegpe) |
| [**noreply**](https://github.com/noreply) | [**par73e**](https://github.com/par73e) | [**kevin9327**](https://github.com/kevin9327) | [**Bernardxu123**](https://github.com/Bernardxu123) |
<!-- reasonix-top-contributors:end -->

特别感谢 [**Bernardxu123**](https://github.com/Bernardxu123) 设计的项目 logo和开场视频。

<p align="center">
  <a href="https://github.com/1012905/DeepSeek-Reasonix-rs/graphs/contributors">
    <img src="https://contrib.rocks/image?repo=1012905/DeepSeek-Reasonix-rs&max=100&columns=12" alt="1012905/DeepSeek-Reasonix-rs 贡献者" width="860"/>
  </a>
</p>

<br/>

---

<p align="center">
  <sub>GPL-3.0-only —— 见 <a href="./LICENSE">LICENSE</a> 与 <a href="./NOTICE">NOTICE</a></sub>
  <br/>
  <sub>由 <a href="https://github.com/1012905/DeepSeek-Reasonix-rs/graphs/contributors">1012905/DeepSeek-Reasonix-rs</a> 社区共建</sub>
</p>
