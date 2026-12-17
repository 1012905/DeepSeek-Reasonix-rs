# Agent TUI 需求文档

状态：设计中

## 1. 产品定义

一个纯 Rust 的终端应用，只提供通用交互前端；所有 agent 能力由外部适配器进程通过本地 stdio 协议提供。前端内部不存在任何特定 agent 的业务逻辑

### 1.1 目标

- **通用接入**：任何 agent 实现适配器协议即可接入，语言不限
- **能力驱动**：适配器未声明的能力，在 UI 中完全不存在
- **终端优先**：全量键鼠、全屏 TUI、富文本、图片、数学、图表
- **低资源**：低 CPU、内存 占用

## 2. 职责边界

| 角色 | 负责 | 不负责 |
| --- | --- | --- |
| 前端 | 终端 IO、渲染、输入与鼠标、会话视图、能力门控、通知、主题、i18n、配置 | 会话真相、工具执行、认证、持久化 |
| 适配器 | 会话与回合、事件、工具、审批/问卷、模型、认证、持久化、跨进程写互斥 | 布局、配色、键位、终端转义 |
| 终端 | 显示与输入 | 业务语义 |

## 3. 运行模型

- **单适配器**：一个 TUI 进程只连接一个适配器；更换适配器需重启 TUI
- **多会话**：适配器进程内托管多个会话；同一时刻只有一个附着会话，其余为停放
- **停放 ≠ 暂停**：停放会话继续运行，回合继续生成；切换只改“看哪个”，不停止会话
- **运行中可切换**：回合运行期间允许切换视图；不支持时按能力降级
- **退出**：TUI 进程退出即挂载集清零，所有会话结束；前端不持久化 transcript
- **跨进程占用**：由适配器检测并返回 `occupied`；前端只显示原因并拒绝进入，不维护全局账本
- **适配器退出**：程序退出

## 4. 适配器接入与管理

- **显式指定**：`--adapter <命令>` 或配置文件；不自动扫描
- **握手**：启动后交换协议版本、能力集、身份信息；major 不兼容时明确报错并退出
- **输出通道**：stdout 仅承载协议；stderr 作为诊断输出；协议消息不得混入日志
- **版本**：major/minor 协商；未知可选字段忽略，未知 major 拒绝
- **能力变更**：适配器可随时发布 `capabilities.changed`，前端重算 UI 且不丢当前视图与焦点
- **诊断**：提供适配器一致性检查工具，校验协议与能力声明

## 5. 协议需求

| 编号 | 要求 |
| --- | --- |
| PR-1 | 会话级消息在 `params` 带 `session`；会话级事件带单调 `seq`，支持断线重放与去重 |
| PR-2 | 方法集：`session.create/list/attach/fork/interrupt/rename/delete`、`session.compact`、`models.list`、`model.set`、`agents.list`、`agent.set`、`permission.set`、`prompt`、`command.invoke`、`commands.list`、`goal.set/pause/resume/clear`、`files.complete`、`blob.get`、`ui.response`、`ui.dismiss` |
| PR-3 | 事件集：回合开始/增量/完成/失败、用户消息、工具调用与结果、用量、状态、请求、请求结算/撤回、上下文压缩、能力变更、通知、错误、待办、子代理、状态字段、目标快照、前端挂起/恢复、退出请求 |
| PR-4 | `attach` 返回分页历史；无 `sessions.replay` 时前端必须常驻保留该会话投影 |
| PR-5 | 停放会话的事件继续推送；前端按会话维护状态、未读与待处理请求 |
| PR-6 | 审批、问卷、计划评审为会话级请求，选项与反馈能力由适配器声明 |
| PR-7 | 背压按会话公平：有界队列、合帧、按会话取消，长输出不得饿死其他会话 |
| PR-8 | 大对象（图片、附件、长历史）使用 blob 引用与限额，字节经 `blob.get` 分块传输，不进入事件流 |
| PR-9 | 错误类型化：`auth` / `rate_limit` / `context_overflow` / `cancelled` / `tool_failed` / `protocol`，含可重试标记与作用域 |
| PR-10 | 本地化：适配器发送状态码 + 参数，由前端翻译；模型输出为自由文本，不翻译。`suspend` / `exit_request` 的展示文案例外，由适配器提供纯文本，前端只本地化标题标签与按钮 |
| PR-11 | 安全：适配器不得传布局、HTML、原始 ANSI；所有文本清洗；链接需用户手势；不得触发自动执行 |
| PR-12 | 通用 UI 请求仅限 `select` / `confirm` / `form` / `notify`，前端负责渲染；`form` 由扁平字段描述（文本/多行/布尔/选择）组成 |
| PR-13 | `form` 应答的 `value` 为对象且按字段 kind 定型，`default` 遵循同一映射；前端发送前校验 `required` 与类型，其余请求类型的 `value` 由适配器定义并透传 |
| PR-14 | `session.rename` / `session.delete` 应答为 `null`；适配器必须分别发出 `session_updated` / `session_removed`，前端不据应答自行改标题或删项 |
| PR-15 | 命令命名空间：前端保留 `/new` `/help` `/settings` `/sessions`（别名 `/resume`） `/files`（别名 `/tree`） `/doctor` `/provide` `/trace`（别名 `/track`） `/model` `/agents` `/effort` `/compact` `/rewind` `/goal` `/rikkatui` `/editor` `/quit` `/vim` `/skill`；`/kernel` 仅在启动配置有有效组时保留，否则按普通文本；适配器命令不得覆盖 |
| PR-16 | 键位归前端所有；适配器只能声明动作与命令，不能绑定按键 |

## 6. 能力门控

- 能力 = `域.能力` 的稳定 id；域只是命名空间，不可声明；适配器以扁平 id 数组声明，缺失即视为不支持
- 能力树共 16 个域、57 个 feature，其中 2 个 planned
- 硬依赖缺失时节点及其下游阻断；软依赖缺失时能力保留，进诊断并走降级路径
- 一个能力缺失必须同时隐藏**五个面**：键位、命令、菜单、面板、帮助
- 未知能力忽略（向前兼容）；缺失不伪造 no-op；运行时拒绝显式报错
- `planned` 能力保留 id 但不可声明，查看器显示未实现
- 提供能力查看器（`/doctor` 或 `/capabilities`），区分“未实现”与“故障”

| 能力组 | 主要能力 |
| --- | --- |
| 对话 | `chat.stream`、`chat.reasoning`、`chat.tools`、`chat.diff`、`chat.images` |
| 提示 | `prompt.send`、`prompt.delivery`（steer/follow-up/interrupt）、`prompt.attachments`（planned） |
| 交互 | `interaction.approvals`、`interaction.permission`、`interaction.questions`、`interaction.plan_review`、`interaction.suspend`、`interaction.exit` |
| 模型 | `models.list`、`models.switch`、`models.effort` |
| Agent | `agents.list`、`agents.switch` |
| 会话 | `sessions.list/create/delete/title/interrupt/compact/replay/park/switch_running/fork/rewind`、`sessions.export`（planned） |
| 上下文 | `files.complete`、`files.shared`（planned）、`status.fields`、`status.usage`、`status.cost`、`context.inject` |
| 任务 | `tasks.todos`、`tasks.subagents` |
| 扩展 | `commands.invoke`、`commands.list` |
| 事件 | `events.timestamp` |

多会话的完整档位是 `sessions.park + sessions.replay`：同时满足才能“停放继续跑 + 切回历史完整”；`sessions.park` 对 `sessions.replay` 是软依赖，缺 replay 时仍可停放，只按降级规则提示历史不可用

## 7. UI 需求

| 编号 | 要求 |
| --- | --- |
| UI-1 | 显示：全屏 TUI（alternate screen），开启鼠标上报与焦点事件 |
| UI-2 | 屏幕：引导、落地页、对话、轨迹、会话管理、文件树、设置、帮助、诊断；浮层：补全、审批、问卷、计划评审、大图预览、重写确认、适配器挂起等待、适配器退出确认。屏幕以横向多列并存，没有侧栏，侧栏就是一个窄列；列里还可以嵌一块子屏（如会话屏右侧的轨迹），它不占列、不进返回栈，首版只放只读屏 |
| UI-3 | 会话管理：列表、新建、切换、打断、删除、搜索、按工作目录分组、未读与待处理标记；分组按 cwd 所属仓库的主 checkout：子目录与 linked worktree 归主 checkout，非 git 目录退回自身，同名工作区补父目录前缀；主界面新建会话的默认工作区是程序 cwd，可经左下角目录按钮用目录选择器改选，只作用于下一次新建；左下角拆成目录与分支两个按钮，分支按钮开分支管理浮层，列出本地与远程分支，目标为当前目录切换、复用已有 worktree 或新建 worktree；选择只是待选，只有发出首句时才执行，换分支先确认，失败中止并还原草稿；worktree 新建或复用后会话与落地页 cwd 指向该路径；未落地的待选让底角显示目标分支并加 `*`；目录不在 git 仓库、detached HEAD 或没有 `sessions.create` 时退化为「目录名:分支」单按钮；不支持的动作隐藏 |
| UI-4 | 鼠标：全量支持。滚轮按位置路由且浮层阻断；拖选/双击/三击只建选区，右键复制并取消选区（正文与输入框同一条手势）；输入框点击定位、拖选、Shift+click、双击选词；单击工具卡、图片、链接、菜单、审批、轨迹、设置；会话行与文件树行单击只选中、双击进入；底座提示、状态行的模型/agent 段与浮层按钮可点并悬停高亮；悬停只画底色，键盘焦点由点击决定，编辑态不产生悬停聚焦；选区复制走 OSC 52 + 原生回退 |
| UI-5 | 键盘：菜单、历史、vim、全屏草稿、分屏、轨迹、复制、中断；键位由前端定义并可配置。Vim 输入由 `vim` feature 提供（默认开），只作用于提示词草稿；开启后从普通模式开始，`i`/`a`/`o` 等进插入，`Esc` 回普通，草稿在正文前标出当前模式；普通/可视模式的字母、符号、数字归 Vim，Enter/Tab/BackTab/方向键/退格/Delete 仍走原动作，空草稿的 `/` 按字面插入以便直接输入斜杠命令，`/vim [on|off]` 与 `[ui] vim` 两处都能开关 |
| UI-6 | 输入：多行、CJK/emoji 宽度、输入法、撤销、图片 chip（上行与回显）、粘贴、外部编辑器、发送/排队/打断三种投递 |
| UI-7 | 消息渲染：流式 Markdown、表格、代码块、思考折叠、工具卡、压缩条目、并排 diff、虚拟化滚动、长会话有界缓存 |
| UI-8 | 富媒体：Mermaid 与 LaTeX 均需支持，纯 Rust 实现，具备文本与图形两条输出路径；不可用时回退代码块并提示 |
| UI-9 | 图片：Sixel 缩略图，居中大图预览、缩放平移；几何与单图/单帧预算可配置，超限先走色板阶梯、仍超再降采样，失败有行内提示 |
| UI-10 | 主题与 i18n：前端拥有；适配器不得提供颜色；复用参考项目的主题与语言资源格式 |
| UI-11 | 通知：任务完成、后台会话待审批/提问；不自动切换会话 |
| UI-12 | 列即屏幕，无侧栏特权：多会话与页面都以横向列呈现，不设常驻侧栏；列内子屏只用于按需把一屏嵌进某列（首版仅只读屏，如会话屏按 `t` 挂出的轨迹），不做常驻侧栏；侧栏面板（会话概览、任务/待办、子代理、工作区）另立后续计划 |

## 8. 非功能需求

| 编号 | 要求 |
| --- | --- |
| NFR-2 | 内存/性能：空闲 RSS ≤ 15 MiB；启动到落地页首帧 ≤ 150 ms；10 万行首帧 ≤ 100 ms；滚动 p95 ≤ 16.7 ms |
| NFR-6 | 测试：mock 适配器能力矩阵、黄金帧、PTY 鼠标/终端回归、协议一致性套件 |
| NFR-7 | 日志：活动 TUI 不向 stdout 打印；诊断走 stderr 或文件，默认脱敏 |
| NFR-8 | 依赖策略：`ratatui` 仅作合成/布局/测试基座；数学与图表使用纯 Rust 引擎；渲染只经单一出口 |
| NFR-9 | 分层纪律：crate 归属按 L1 基座 / L2 组件 / L3 拼装，依赖只能向下；L1 不出现领域词，L2 不依赖产品侧，L3 不自绘、不直接操作终端；依赖表是唯一依据，`cargo run -p xtask -- check` 必须通过 |
