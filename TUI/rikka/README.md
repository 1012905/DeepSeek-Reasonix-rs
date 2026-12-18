# Rikka TUI

纯 Rust 通用 Agent 终端 UI，在终端享受 All Agent in.

## 适配器

- [x] OpenCode
- [x] ACP
- [x] Reasonix
- [x] Doubao(CLI)
- [ ] Reasonix@1012905
- [ ] RikkaCode
- [ ] trit@bfxh
- [ ] Reasonix
- [ ] JCode
- [ ] ZCode
- [ ] CodeBuddy/WorkBuddy
- [ ] Claude Code
- [ ] Codex
- [ ] Hermes
- [ ] OpenClaw
- [ ] DeepSeek Harness
- [ ] Crush
- [ ] QoderCN(CLI)
- [ ] Qoder(CLI)
- [ ] Pi
- [ ] Goose
- [ ] Cline
- [ ] Cursor
- [ ] Gemini(CLI)
- [ ] Trae
- [ ] MiniMaxCode
- [ ] KimiCode
- [ ] Antigravity
- [ ] Kiro

## 适配器能力

- [x] 列出模型
- [x] 思考等级
- [x] Agent切换
- [x] 收发消息
- [x] 工具卡片
- [x] 会话管理
- [x] 上下文、Token统计
- [x] rewind
- [x] fork
- [x] 压缩
- [x] 目标
- [x] Skill
- [x] 发送图片
- [x] 供应商设置
- [x] MCP 注入
- [x] Token明细
- [x] 子代理
- [x] TODO
- [ ] Token速率
- [ ] 上下文明细
- [ ] 费用统计
- [ ] MCP 管理界面
- [ ] 权限

## feat

- [x] i18n
- [x] 通知
- [x] 配置系统
- [x] 鼠标键盘交互全支持
- [x] 图片、Mermaid、数学公式显示
- [x] 窗口、消息模型
- [x] 工作区切换
- [x] 主题
- [x] Markdown
- [x] better Logo
- [x] GOAL
- [x] Better输入框
- [x] Worktree
- [x] Vim 输入模式
- [x] 供应商、模型识别
- [ ] @快捷命令
- [ ] 路径补全
- [ ] 媒体模式（None/emoji/unicode/image/nerdfonts）
- [ ] 快捷键编辑
- [ ] 好看的TUI/cosplay GUI
- [ ] 角色立绘
- [ ] 养一只大肥鱼
- [ ] 对话互导
- [ ] 配置互导（Skill，记忆）
- [ ] UI 文档
- [ ] 提示词优化
- [ ] 定时任务/消息
- [ ] Word、Execl、Music、Vim、Sqite、Image、Files视窗
- [ ] Shell模式
- [ ] 下一步预测

## 屏幕

- [x] 落地页
- [x] 对话页
- [x] 会话管理
- [x] 文件树（带git）
- [x] 轨迹
- [x] 供应商配置
- [ ] 会话信息
- [ ] 子代理
- [ ] TODO
- [x] 引导页
- [ ] 适配器切换页
- [ ] 终端, 文本文件查看器, CSV, Execel, Word 文件查看器
- [ ] 关于界面

## RCIP

- [x] SVG 显示
- [x] 多智能体协作
- [ ] 实时进度提示
- [ ] GOAL
- [ ] 交互式卡片（终端）
- [ ] 自动审批
- [ ] 条件回复
- [ ] RCIP Skill

## 远程

- [x] Windows/Unix（终端）
- [ ] 远程协议
- [ ] 远程连接
- [ ] 网页端（终端）
- [ ] 网页端
- [ ] 移动端（安卓，终端）
- [ ] 移动端（安卓）
- [ ] 移动端（Apple，终端）
- [ ] 移动端（Apple）
- [ ] 移动端（鸿蒙，终端）
- [ ] 移动端（鸿蒙）

## 发布

- [ ] 认真写 README.md
- [ ] 宣传推广
- [ ] 建网站

## 目标

- [x] 冷启动内存 < 5MiB
- [x] 全量大小 < 21Mib
- [x] 裁剪+压缩后大小 < 2Mib
- [ ] Rust 终端 UI 底层库
- [ ] 比肩 T3Code
- [ ] 超越 Herdr
- [ ] 百万用户

## 构建与运行

```text
cargo build --release --workspace
agent-tui --adapter <program> [-- <adapter args>...]
```

开发时用 `cargo xtask run` 启动 `agent-tui`：

```text
cargo xtask run --adapter <program> [-- <adapter args>...]
```

### 构建矩阵

| 目标 | 命令 | 媒体链路 | Windows x86_64 release |
| --- | --- | --- | --- |
| 默认 | `cargo build --release --workspace` | 全量 | 17.77 MB；UPX 5.97 MB |
| 无媒体 | `cargo build --release -p agent-tui --no-default-features` | 编译期移除 | 4.83 MB；UPX 1.59 MB |

`media` 与 `vim` 是编译期 feature，默认开启；`--no-default-features` 会同时关掉媒体链路与 Vim 输入

### 发版构建

release profile 已开到 `lto = "fat"`、`codegen-units = 1`；在此基础上发版走两遍 PGO：

```text
rustup component add llvm-tools
python scripts/release_pgo.py
```

脚本先插桩构建，跑无头负载（`agent-tui --smoke`、`media-lab --bench`、`render-gallery --bench`），
合并 profile 后按 profile 重编；产物在 `target/<triple>/release/`，与 release workflow 同一套流程。
`--no-train` 只出插桩包，`--target` 换目标三元组

release workflow 另编三个适配器并附带包根目录的出厂 `startup.toml`：`adapters/acp2rsjp/acp2rsjp`、`adapters/reasonix/reasonix-adapter`（Windows 带 `.exe`，`+crt-static`）与 `adapters/opencode/`（opencode-adapter 的 `dist` 去掉 `.js.map`，附 `package.json` 与生产依赖 `node_modules`）

调试包走 `.github/workflows/release-debug.yml`（手动 `workflow_dispatch`）：debug 编译，目录结构与发版包相同，只上传 Actions artifact，不创建 Release

代价是全量两遍编译（Windows x86_64 实测约 30 分钟），产物 18.68 MiB，仍低于 CI 的 20 MiB 门槛

适配器也可以写在配置里：

```toml
[adapter]
command = "agent-adapter"
args = ["--stdio"]
```

之后直接运行 `agent-tui`。`--adapter` 始终覆盖配置

## 配置

优先级：`--config <path>` > `RIKKA_TUI_CONFIG` > 平台用户配置

| 平台 | 路径 |
| --- | --- |
| Windows | `%APPDATA%\agent-tui\config.toml` |
| Unix | `$XDG_CONFIG_HOME/agent-tui/config.toml`，未设置时 `~/.config/agent-tui/config.toml` |

```toml
[ui]
theme = "purple"             # purple（六花紫） | light | dark（默认） | themes/ 下的自定义主题
language = "auto"            # auto | zh-CN | en-US
mouse = true
vim = true                   # 提示词草稿的 Vim 输入
media_mode = "auto"          # auto | text | graphics
avatar = "portraits/rikka"   # 会话名片头像：group/id，只接受按格像素分档的资产
notifications = "on"         # off | on：开启时只在终端失焦时通知
syntax = "auto"              # auto | off：代码文本（围栏、文件正文、diff）是否按语言着色

# 图片几何与编码预算：协议、缩略图格盒、预览占内容区比例、预览硬上限
[ui.image]
protocol = "auto"            # auto 跟随探测；sixel | halfblocks | none 固定；--image-protocol 优先
thumbnail = [40, 12]
preview_ratio = [90, 85]
preview_max = [160, 48]
# cell_px = [8, 16]          # 覆盖终端探测到的单元格像素
frame_budget = 2097152      # 单帧新发射字节上限，三档共享，不得小于任一档的单图上限

# 单图预算按来源分三档；超限先走色板阶梯，仍超再降采样
[ui.image.photo]
payload_limit = 1048576     # 普通图片的单图编码字节上限
min_scale_percent = 50      # 降采样下限（相对原始目标像素）

[ui.image.mermaid]
payload_limit = 524288      # Mermaid 栅格
min_scale_percent = 75

[ui.image.math]
payload_limit = 524288      # 数学栅格
min_scale_percent = 75

# 文件选择器列：名称与修改日期恒开，大小列默认关
[ui.file_picker]
show_size = false

# 提示词注入：设置屏也可修改
[inject]
rcip_brief = false           # 落地页首条消息自动附带 RCIP 说明
time_context = false         # 每条用户消息前注入本地时间上下文

[keys]
send_prompt = ["enter", "alt+s"]   # Enter 不可改绑，再加一个发送键
scroll_up = ["up", "ctrl+k"]
```

- 设置屏（`/settings`）可修改主题、语言、媒体模式、通知策略、消息注入与鼠标；供应商与模型管理经 `/provide` 进入；`[keys]` 与适配器命令只走配置文件
- 键位动作名使用 `snake_case`；chord 用 `+` 连接，例如 `ctrl+shift+e`、`alt+left`、`f8`。保留键（`Enter`/`Esc`/`Tab`/`Backspace`/`Delete`/`Ctrl+C`/`Ctrl+D`）只读：别的动作不能占用，重绑也不会把它们从原动作上拿掉；写与默认一致的值视为无操作。冲突与非法项告警后忽略，不影响启动

### 启动配置

独立的只读 `startup.toml`，供 `/kernel` 与无适配器启动时的引导屏使用。查找顺序：`RIKKA_TUI_STARTUP_CONFIG` 指定的路径 > 进程当前目录 `startup.toml` > 平台用户配置目录 `startup.toml`（与 `config.toml` 同根）> 可执行文件同目录 `startup.toml`；逐层取第一个解析成功且至少有一组有效组的来源，都没有时 `/kernel` 隐藏且无适配器启动仍打印帮助。发版包在可执行文件同目录自带一份出厂 `startup.toml`

`config.toml` 与 `startup.toml` 的字符串字段都支持 `${VAR}` 环境变量展开：`RIKKA_TUI_EXE_DIR` 始终指向当前可执行文件所在目录（适配器子进程同样能读到），其余取进程环境；未定义或格式错误的引用原样保留并告警

```toml
[[kernel]]
id = "work"
description = "工作环境"            # 可选，选择器里展示
args = ["--adapter", "opencode", "--", "--serve"]   # 重启后的完整命令行参数
cwd = "../repo"                     # 可选，相对 startup.toml 所在目录
env = { FOO = "bar" }               # 可选，叠加当前进程环境，同名覆盖
```

- 无参数启动（或只传 `--config`）且 `--adapter` 与 `config.adapter.command` 都没有、但找到有效启动组时，进入空的引导屏并弹出必选的启动组选择器：`Esc` 与点外面不收起，选中后确认启动（确认框可取消回到选择器），确认后恢复终端并按该组参数重新开始一次启动；`Ctrl+C` 先收起浮层，空屏再按退出
- `/kernel` 无参打开选择器，`/kernel <id>` 直接确认；确认后结束当前会话、恢复终端并按该组参数重新开始一次启动
- `--kernel <id>` 启动时直接套用该启动组：以其 `args`/`cwd`/`env` 重新开始启动流程，其余命令行参数被启动组替换；未知 id 报错退出
- `args` 完全替换重启后的命令行参数（不合并当前参数），`cwd` 须是已存在目录；坏条目逐项告警丢弃，重复 `id` 后写者胜
- 不持久化选择，不注入内部标记；重启后就是一次普通启动

## 主题

`themes/<name>.json` 与配置同目录：

```json
{
  "name": "sakura",
  "displayName": "Sakura",
  "base": "purple",       // light | purple | dark
  "colors": { "accent": "#FF9EC7", "text": "#E8E6E0" } // 支持 `#rgb`、`#rrggbb`、`#rrggbbaa`、`rgb(r,g,b)` 与 `ansi:<16 色名>`
}
```

