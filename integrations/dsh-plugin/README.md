---
owner: @esengine
backup: @SivanCola
status: active
reviewed: 2026-10-17
---

# dsh-plugin-reasonix

English | [中文](#中文)

[Website](https://1012905.github.io/DeepSeek-Reasonix-rs/) · [Documentation](../../docs/DSH.md) · [Source](../../README.md)

Use [Reasonix](../../README.md) as a subagent in [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness) (`dsh`). The package is configuration only: one patch layer that points Harness's `subagent-acp` provider at `reasonix-rs acp` and exposes it to the model as a `reasonix` tool. It contains no code.

## Before you install

1. Install Reasonix and run `reasonix-rs setup` once on the same machine. Reasonix reads its provider key from its own home, not from environment variables, so Harness cannot pass one.
2. Make sure `reasonix` is on the `PATH` of the process that runs `dsh`.

## Install

```sh
dsh plugin --profile <profile> add github:1012905/DeepSeek-Reasonix-rs#path:/integrations/dsh-plugin
```

The package is not on npm; `pnpm` installs the `integrations/dsh-plugin` subdirectory of this repository (the `path:` selector, see [pnpm package sources](https://pnpm.io/package-sources)).

## After installing: switch it on

An installed plugin starts **off**. Open its page in the DSH Web UI and turn the switch on.

- The switch and both components must read Running. Turning it on in a running `dsh web` is enough: the next new session has the `reasonix` tool (observed on `dsh` 0.2.1-rc.2). Restart `dsh` only if it is still missing.
- While it is off the model may run `reasonix -p` in its own shell.
- That looks like a delegation and is not one: there is no subagent, and the permission policy below does not apply.

## What it changes

| Row | Effect |
| --- | --- |
| `subagent-acp-reasonix` | Spawns `reasonix-rs acp` for each delegation; `permission: reject`. |
| `tool-subagent-reasonix` | Adds the `reasonix` tool (`prompt`, `description`, optional `cwd`); `maxDepth: provider-managed`, which the provider requires. |

## Optional: connect to the running Studio

The bundled row spawns a fresh `reasonix acp` process for each delegation. If Studio is already running on the same machine and you want the delegate to reach the host's open sessions instead, override the args in your own `cordis.patch.yml`:

```yaml
args: ['acp', '--attach']
```

The shim reads the Studio endpoint record, completes the loopback token handshake, and relays stdio to the host. The bundled patch layer keeps the standalone `['acp']` default; the attach override lives in your local patch file.

## Permissions

- `permission: reject` is the default. Every approval card Reasonix raises is declined, so the child can read and research but cannot write files or run commands that need approval.
- `permission: allow` makes Harness accept every card automatically. The delegated task can then do anything Reasonix's tools can do in that workspace.
- Change the policy only in your own `cordis.patch.yml`, for a task and workspace you would approve wholesale.

Details, what the parent receives, and limits: [Using Reasonix from DeepSeek Harness](../../docs/DSH.md).

## Versions

The provider version must equal your `dsh` version. This release pins `dsh` 0.2.1-rc.2.

---

## 中文

[官网](https://reasonix.io) · [文档](../../docs/DSH.md) · [源码](../../README.md)

把 [Reasonix](https://github.com/1012905/DeepSeek-Reasonix-rs) 作为子智能体接入 [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness)（`dsh`）。本包只有配置，没有代码：一层补丁，让 Harness 的 `subagent-acp` 提供方去启动 `reasonix-rs acp`，并以 `reasonix` 工具的形式暴露给模型。

**安装前**

1. 在同一台机器上安装 Reasonix 并运行一次 `reasonix-rs setup`。Reasonix 只从自己的主目录读取模型密钥，不读环境变量，所以 Harness 无法替它传密钥。
2. 保证运行 `dsh` 的进程的 `PATH` 里有 `reasonix`。

**安装**

```sh
dsh plugin --profile <profile> add github:1012905/DeepSeek-Reasonix-rs#path:/integrations/dsh-plugin
```

包不在 npm 上：`pnpm` 通过 `path:` 选择器安装本仓库的 `integrations/dsh-plugin` 子目录（见 [pnpm package sources](https://pnpm.io/package-sources)）。

**安装后：打开开关**

插件装好后默认是“关闭”的。到 DSH Web 界面的插件页打开它的开关。

- 开关和两个组件都显示 Running 才算生效。在运行中的 `dsh web` 里直接打开就够了，下一个新会话里就有 `reasonix` 工具（在 `dsh` 0.2.1-rc.2 上实测）；仍然没有再重启 `dsh`。
- 没打开时，模型可能改在自己的 shell 里直接运行 `reasonix -p`。
- 这看起来像委派，其实不是：没有子智能体，下面的权限策略也不起作用。

**可选：连接正在运行的 Studio**

补丁层默认每次委派都启动一个新的 `reasonix acp` 进程。如果同一台机器上 Studio 已经在运行、希望子智能体连接宿主已打开的会话，可以在你自己的 `cordis.patch.yml` 里覆盖参数：

```yaml
args: ['acp', '--attach']
```

shim 读取 Studio 端点记录、完成回环 token 握手，并把 stdio 转发到宿主。补丁层保持独立 `['acp']` 默认；attach 覆盖只写在本地补丁文件中。

**权限**

- 默认 `permission: reject`：Reasonix 弹出的每个审批卡都会被拒绝，子智能体只能读和调研，不能写文件或执行需要批准的命令。
- `permission: allow` 会让 Harness 自动同意所有审批卡，被委派的任务可以在该工作区里做 Reasonix 工具能做的任何事。
- 只在你自己的 `cordis.patch.yml` 里，为你愿意整体放行的任务和工作区才改成 `allow`。

详细说明见 [Using Reasonix from DeepSeek Harness](../../docs/DSH.md)。

**版本**：提供方版本必须与你的 `dsh` 版本一致，本版本固定为 `dsh` 0.2.1-rc.2。
