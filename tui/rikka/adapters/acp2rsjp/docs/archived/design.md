# acp2rsjp 设计方案

ACP 与 agent-tui 适配器线协议之间的桥。对 ACP agent 是 client，对 agent-tui 是 adapter server；接入一个新 agent 只需给启动命令与可选 profile

协议依据：`reference/agent-client-protocol-main`（schema v1，ACP 协议版本 1）；agent-tui 侧以 `crates/protocol`、`crates/model` 与 `docs/architecture.md` 第 5 节为准

## 1 定位与边界

做：一条 ACP 连接驱动一个 agent 子进程并暴露多会话；`session/update` 归一化成事件，权限与表单落 `ui.request`；本地事件日志支撑 attach 回放；会话列表默认取 agent 的持久列表，声明 `loadSession` 时把整段历史回放成回合；profile 吸收差异，不写产品名分支

不做：桥是独立进程，不塞进主 crate 的 `adapter` / `shell`；不伪造 ACP 没有的能力（分叉、回退、压缩、计划审批）；不实现 `fs/*` 与 `terminal/*`

## 2 协议对位

传输同为 NDJSON JSON-RPC 2.0 over stdio；适配器是纯 server，ACP 双向（agent 也会发请求）；回合与历史的差异见 §3

| 维度 | agent-tui 适配器 | ACP v1 |
| --- | --- | --- |
| 方法面 | 25 个 L0 方法 + `event` 通知 | 13 个 agent 方法 + 11 个 client 方法 |
| 事件 | 22 个 `AdapterEvent` 变体 | 21 个 `SessionUpdate` 变体 |
| 能力 | 39 个 feature + 12 个域，握手整份 id 数组快照 | agent / client / session 三层，握手交换 |

## 3 差异与对策

- 双向请求：读线程只解析转发，主循环统一处理反向请求；权限与表单转 `ui.request` 并挂起 ACP 请求 id；`fs` 与 `terminal` 不声明
- 阻塞回合：`prompt` 立即回 turn id 并异步发 `session/prompt`，响应到达才发 `turn_completed` / `turn_failed`
- 全局目录：rikka 是全局 models/agents/effort，ACP 只有 `modes` / `configOptions`；首个会话后提取目录并发 `capabilities.changed`，详见 §4.3
- 分页回放：attach 要 cursor/limit，`session/load` 一次性且无 turn 边界；自建每会话事件日志分页，跨进程恢复不做
- 会话列表：ACP 有 `session/list`，但适配器内部的 prompt/attach/delete 都按本地会话 id 走；`acp` 模式（默认）把 agent 的结果映射进来，本进程建过的沿用原 `s-N`，可恢复的陌生会话以 agent 的 sessionId 登记；`local` 模式只列桥自己的表
- upsert 工具卡：`content` 整组替换、diff 给全文；`tool.rs` 状态机合并更新，跨边界发事件，`diff.rs` 用 old/new 合成 patch

## 4 映射

### 4.1 入站：ACP → rikka

| ACP 消息 | rikka 结果 | 说明 |
| --- | --- | --- |
| `agent_message_chunk` / `agent_thought_chunk` | `content_delta(text/thinking)` | `messageId` 作 `segment`，缺失时自增 |
| `tool_call` | `content_delta(tool_call)` | `name` 优先程序名，退回 title；`rawInput` 紧凑 JSON |
| `tool_call_update(completed/failed)` | `content_delta(tool_result)` | 文本拼接；空输出写「(无输出)」 |
| `tool_call_update` 的 diff | `content_delta(diff)` | old/new 合成 patch，`call_id` 挂工具卡 |
| `plan` | `todos` | status 三态直映；id 用 `plan-<序号>` |
| `available_commands_update` | 刷新命令缓存 | `commands.list` 数据源，不发事件 |
| `current_mode_update` / `config_option_update` / `session_info_update` | `session_updated` | 目录变化再升级；标题钉住；时间用本地钟 |
| `usage_update` | `status_fields` | 上下文占用与累计成本 |
| `notice` | `notice` 事件或会话内块 | 有会话归属时进会话 |
| `compaction*`、`subagent_update`、`session_message*` | 不接收 | 未声明对应能力 |
| `session/request_permission` | `ui.request(approval)` | 四个 option kind 直映，`optionId` 即应答值 |
| `elicitation/create`（form） | `ui.request(form)` | 扁平 primitive schema；url 模式回 decline |
| `fs/*`、`terminal/*` | 回 `method not found` | 未声明能力 |
| 未知 notification / request | 记 stderr 后忽略 / 回 `-32601` | ACP 允许扩展方法 |
| prompt 响应 end_turn / cancelled / refusal | `turn_completed` / `turn_failed(cancelled)` / `turn_failed` | refusal 用 stopReason 作 message |
| prompt 响应 max_tokens / max_turn_requests | `turn_completed` + notice | 提示截断 |
| JSON-RPC 错误 | `turn_failed` 或命令错误 | `auth_required` → `Auth`；其余按消息分类 |

### 4.2 出站：rikka → ACP

| rikka 方法 | ACP 动作 | 说明 |
| --- | --- | --- |
| `initialize` | `initialize` | 版本锁 1；能力翻译见第 5 节 |
| `session.create` | `session/new` | 双向 id 映射；cwd 绝对化；`modes`/`configOptions` 进目录 |
| `session.list` | `acp` 模式调 `session/list`；`local` 模式不调 | 翻完游标（`list_cwd = false` 时不下发 cwd）；本地建过的沿用 `s-N`；陌生会话只有 agent 声明 `loadSession` 或 `resume` 时才登记，其余隐藏（`restore = off` 亦然）；agent 报错原样透传，不降级 |
| `session.attach` | 首次附着未载入的会话时按能力载入 | 声明 `loadSession` 的调 `session/load`，回放合成为回合再分页；只声明 `resume` 的调 `session/resume`，历史为空并带 `history.unavailable`；两者的 `modes`/`configOptions` 都并入会话与目录 |
| `session.interrupt` | 有在途调用时 `session/cancel` | 清队列，pending 按 superseded 收尾；不关闭 ACP 会话 |
| `session.rename` | 本地；声明 title 时后台 `set_title` | 失败只发 notice，不撤销本地改名 |
| `session.delete` | 本地；声明 delete 时 `session/delete` | 先删本地并发 `session_removed` |
| `prompt` | `session/prompt` | 异步；turn id 本地分配；附件按 `blob.put` 收齐后转成 `[Text, Image…]` 内容块 |
| `model.set` / `effort.set` | `session/set_config_option` | model / thought_level 类别 option |
| `agent.set` | `session/set_mode` | 目录来自 mode 类别 option 时改用 set_config_option |
| `command.invoke` | `session/prompt` | 还原成 `/name args` 文本发送 |
| `commands.list` | 读本地缓存 | 来自 `available_commands_update` |
| `blob.put` | 无 | 上行附件按块收齐，核对总长与 sha256；未知会话回参数错误 |
| `blob.get` | 无 | 会话图片缓存与上行附件都按 256 KiB 分片；未知 blob/offset 回业务错误 |
| `ui.response` | 对应反向请求的应答 | approval 取 optionId，form 取对象 |
| `ui.dismiss` | 用户放弃请求 | approval / elicitation 均回 ACP 取消 |
| `shutdown` | 关 agent stdin | 等退出，2s 超时后 kill |

### 4.3 目录提取

从 `session/new` 响应与会话更新按优先级：

1. `modes` → `AgentSpec` 列表，当前值进 `SessionMeta.agent`
2. `category=model` 的 select → `ModelSpec` 列表，当前值进 `model`
3. `category=thought_level` 的 select → `efforts`，挂当前模型，所有模型共享
4. `category=mode` 与 `modes` 二选一，优先 `modes`；其余 `speed`/`model_config` 等进 `status_fields` 或忽略

`catalog.rs` 是纯函数：`(modes, config_options) -> Catalog { models, agents, efforts, current }`

目录以首个成功会话为准，后续会话只更新当前值；来源会话被删时由下一个报告选项的会话接手。`catalog.*_option` 只在 agent 没报 `category` 时补

## 5 能力声明

三档：启动即声明（21 项）、按 ACP 能力声明、会话后升级（目录齐备后最多 26 项，status 动态另计）

启动即声明：`chat.stream`、`chat.reasoning`、`chat.tools`、`chat.diff`、`chat.images`、`prompt.send`、`prompt.attachments`、`prompt.delivery`、`tasks.todos`、`commands.invoke`、`commands.list`、`interaction.approvals`、`interaction.questions`、`interaction.suspend`、`events.timestamp`、`sessions.create`、`sessions.list`、`sessions.replay`、`sessions.park`、`sessions.interrupt`、`sessions.title`、`sessions.delete`。其中 `sessions.list` 在 `acp` 模式下要 agent 声明 `sessionCapabilities.list` 才宣告；`prompt.attachments` 只在 agent 声明 `promptCapabilities.image` 时宣告

`interaction.questions` 需同时在 `initialize` 的 `clientCapabilities.elicitation` 声明 form；`session.notices` 也要声明，否则 notice 分支只是兜底

会话后升级（首个报告选项的会话发 `capabilities.changed`）：mode → `agents.list`、`agents.switch`；model → `models.list`、`models.switch`；thought_level 且模型非空 → `models.effort`；`usage_update` → `status.fields`，带 `cost` 再加 `status.cost`。目录三组齐备时能力总数为 26 项

不声明 `status.usage`：ACP 没有每回合输入/输出 token

按 `agentCapabilities`：`sessionCapabilities` 的 delete/close/title 决定同步调 ACP 还是只做本地；`loadSession` 与 `sessionCapabilities.resume` 决定 agent 列表里的陌生会话能否登记（都没有就隐藏）；unstable 字段看原始 JSON，不开启 schema crate 的 unstable feature

不声明：`sessions.fork` / `sessions.rewind`（v1 无方法）、`sessions.compact`（无主动压缩）、`sessions.switch_running`（闸门默认 1）、`sessions.export`、`interaction.plan_review`、`context.inject`、`files.complete` / `files.shared`、`tasks.subagents`

`[capabilities] disable` 与 `--disable-capability` 按前缀删除：`models` 删除 `models.*`，`chat.tools` 只删该位；被禁用的父节点不再参与升级。未删除的子节点照常声明，硬前置缺失由前端阻断；方法级校验同时要求硬前置，被禁用的父节点会让依赖方法回 `-32011`

## 6 分层

依赖单向：`adapter` → `bridge` → `acp`；`profile` 被三层读取，不反向依赖。`acp/` 是 ACP client 与子进程，`protocol/` 是线协议类型镜像，`bridge/` 是纯函数与小状态机（diff、工具卡、计划、用量、命令、表单、目录），`adapter/` 持主循环与唯一状态。文件明细见 [INDEX.md](../INDEX.md)

## 7 线程模型

不用 tokio：状态单所有权、超时用 `recv_timeout` 精确控制、避免 async 传染

```text
shell reader/writer ⇄ main loop（唯一状态所有者）⇄ acp reader/writer
                            ▲
             control worker / prompt worker
```

- 主循环持有全部可变状态：会话表、turn、pending、回放、seq、图片缓存；从不阻塞等待 ACP，前端应答挂到 pending
- 控制面（new/close/delete/set_*）一条工作线程；提示面每回合一条，靠 `active_turn` / `prompt_inflight` 保证同会话串行
- 响应标记与通知共用入站通道：prompt 响应常先于最后几条 `session/update`，收尾前等标记追平
- 每条消息与每次 `recv` 超时都扫一次超时；持续 update 时 `recv` 不进 Timeout 分支
- 输出经写通道串行化；桥日志与 agent stderr 走 stderr

握手：拉起 agent → `initialize`（8s）→ 向前端应答，失败直接退出。认证只走 `--probe --auth-method`，凭据由 agent 持久化；serve 遇 `auth_required` 把可用方法写进错误。退出：关 stdin，2s 未退则 kill，再发 `exited`

## 8 关键状态机

### 8.1 会话

`idle ⇄ working ⇄ waiting`

- `idle` 可接受 prompt；`working` 有 turn 在途；`waiting` 有 pending `ui.request`
- `session.new` 期间前端应答挂起，ACP `session/new` 返回才回；预算 9s，失败直接报错，不做乐观创建
- 标题取首条用户消息前 32 字；改名先改本地，声明 title 时后台 `set_title`；用户标题被钉住，agent 报回同一标题才解除；同步失败发 notice，本地保留
- 载入状态见 8.4：空会话在 attach 时才向 agent 要上下文

### 8.2 回合

`queued → gated → running → (waiting_permission) → completed | failed | cancelled`

- 空闲：分配 turn、发 `session_updated(working)`、`turn_started`、`user_message`（带附件引用），应答 turn id；有额度就发 `session/prompt`（文本 + 图片块），没有进闸门
- 忙 + `Interrupt`：已发 ACP 调用则 `session/cancel` 并等宽限；还在闸门里则把截止时间设为当前，下一 tick 本地收尾
- 忙 + `FollowUp`：入队并立即应答；前一轮收尾后启动
- 忙 + `Steer`：ACP 无法插入，按 FollowUp 处理并发 notice 说明降级

`session.interrupt`：

- 空闲：清队列，被丢弃的回合补 `turn_started` / `user_message` / `turn_failed`
- 运行中：有 ACP 调用才发 `session/cancel`；pending 权限回 `cancelled` 并发 `request_cancelled`；响应到达后 `turn_failed(cancelled)` + `session_updated(idle)`
- 闸门中：无调用可取消，截止时间设为当前，下一 tick 本地收尾
- 5s 未返回：本地收尾并保留 `prompt_inflight`，旧调用标 stale 让出额度；排队回合失败；迟到响应只解除占用

### 8.3 工具调用

`pending → in_progress → completed | failed`

- 首次 `tool_call` 立刻发事件（rikka 没有两态，先发保证工具卡尽早出现）；后续 update 只合并字段，`content` 整组替换
- 跨到 completed/failed 发 `tool_result`；含 diff 先发 `diff` 再发结果
- 图片解码进会话 blob，发 `image` 块（带 `call_id`），同 blob 只发一次；卡与结果都发出后释放 content
- 收到 update 但没见过 `tool_call`：补发一次，保持顺序合法

### 8.4 会话载入

`not_loaded → loading → ready | not_loaded`

- `not_loaded`：从 agent 列表登记来的空会话，回放为空
- `loading`：`session/load` 或 `session/resume` 在途；期间的 attach 记成等待者，prompt 入队但不开跑
- 声明 `load` 的走回放：入站 `session/update` 交给合成器，`user_message_chunk` 分段、`tool_call` / `plan` 复用既有桥，`usage` 与 `notice` 丢弃；事件只写回放不发通知，响应带标记，追平后才回 attach，最后一段补 `turn_completed`；回放跑在独立线程，不占控制面
- 声明 `resume` 的只恢复上下文：回放为空，首条应答带 `history.unavailable` notice；两者的 `modes`/`configOptions` 并入会话与目录
- 失败或超时：清空该会话回放与序号，等待者拿原样错误，排队回合补 `turn_failed`，回到 `not_loaded` 可重试；agent 之后推的尾巴按「`not_loaded` 且没有实时回合」丢弃
- 兜底：直接对未载入的会话 prompt 时先起载入，回合排队到 `ready`；attach 与 prompt 共用同一段载入逻辑；agent 可能还在推剩下的回放，`not_loaded` 且没有实时回合时直接丢弃
- 删除会话：等待者回未知会话，在途任务从待应答表摘掉，迟到的结果作废

### 8.5 UI 请求

`pending → resolved | cancelled`

- 分配 `r-<n>`，`UiRequest { kind, title, body, options, fields, expires_at_ms }`，挂会话与 ACP 请求 id
- 权限：四个 option kind 直映；`destructive` 由 `reject*` 推出，超时按拒绝
- elicitation：只接 form 与扁平 primitive schema；string/enum → text/select，boolean → bool，integer/number → text 并在应答还原；array、未知类型、url 整条 decline
- 应答：`ui.response` 带 `value`；approval 取 optionId，form 取按字段 id 键控对象；form 形状、必填或类型不对回 `invalid_params`，请求保持挂起
- 放弃：`ui.dismiss` 不带值，回 ACP 取消并发 `request_cancelled`，`reason` 为 `dismissed`
- 取消：打断、超时、prompt 已结束 → 回 ACP 取消并发 `request_cancelled`

## 9 事件发射

- seq 每会话从 1 递增、单点分配；全局事件（`initialized`、`capabilities_changed`、`exited`、无会话 notice）不带 seq
- `at_ms` 用本机墙钟；发事件前检查能力位，未声明就发是违约
- 每条事件同时写回放；回放每会话 20000 条或 32 MiB（profile 可调），超限丢最旧并记最后丢弃 seq
- attach 默认 limit 100、上限 500，cursor 是上次最后一条 seq；cursor 早于丢失边界时从现存最早一条返回，`next_cursor` 按最后返回的 seq，并发 `notice(replay.truncated)`（带 `dropped`、`first_seq`）
- 图片按 SHA-256 去重，每会话缓存默认 64 MiB，淘汰最旧且至少留一张；上行附件另存原始字节并随会话删除回收；`blob.get` 先查图片缓存再查上行附件，单次 256 KiB，`max_bytes=0` 走默认分片

## 10 错误映射

| 来源 | 映射 |
| --- | --- |
| ACP `-32000 auth_required` | `AdapterError { code: Auth }`；附方法 id 与 `--auth-method` 提示 |
| ACP `-32002` / `-32800` | `Internal` + 原文 / `Cancelled` |
| ACP 其他错误 | 消息含 rate/token/context 关键字归 `RateLimit` / `ContextOverflow`，其余 `Internal` |
| 传输断开 / agent 退出 | `Error` 事件 + `exited` |
| 命令超时 | 桥内 9s 预算；超时移除等待者，迟到响应丢弃，回业务错误 |

## 11 超时与并发

| 项 | 值 |
| --- | --- |
| 握手与命令 | ACP `initialize` 8s，前端侧 10s；`session.create` 9s；列表翻页 9s；历史回放 20s（resume 9s），attach 待应答再留 5s 余量；标题同步 3s；已载入会话的 attach 本地即时 |
| 取消兜底 | 5s |
| 权限与表单 | 默认 5 分钟，超时按拒绝 |
| 探针认证 | 120s（登录可能等浏览器） |
| 退出 | 关 stdin 后 2s，未退则 kill |

`session/cancel` 只能取消提示，不能中断 `session/load`：回放要么等到应答、要么等到 `load_ms` 超时；超时后桥清空回放，agent 后续推送的更新一律丢弃

CLI 可覆盖全部超时与上限，参数见 [README](../../README.md)

并发默认 1，跨会话与同会话都串行；0 表示不设闸门。`flow.pause` 把事件留在内存 outbox，不丢内容；outbox 无独立上限，长期暂停占内存（回放仍有上限）

## 12 profile

`--profile <path>` 启动画像。命令行显式值优先；相对 `cwd` 与带分隔符的 `command` 按画像目录解析，裸命令走 PATH

| 段 | 键 |
| --- | --- |
| `[agent]` | command、args、cwd、env |
| `[timeouts]` | create_ms、set_ms、load_ms、cancel_grace_ms、permission_ms、shutdown_grace_ms、auth_ms |
| `[limits]` | max_concurrent_turns（0 不设闸门）、replay_max_events、replay_max_bytes、blob_max_bytes、blob_cache_bytes |
| `[capabilities]` | disable：前缀删除，与 `--disable-capability` 合并；禁用后方法回 `-32011`，事件不再发 |
| `[catalog]` | model_option / mode_option / effort_option：id 别名，只在 agent 没报 `category` 时补 |
| `[session]` | list：`acp`（默认，问 agent 的 `session/list`）/ `local`（只列桥自己的会话），与 `--session-list` 同义；restore：`auto`（按 agent 能力登记陌生会话）/ `off`（只列本进程建过的），与 `--session-restore` 同义；list_cwd：`session/list` 是否下发 cwd 作过滤，默认 `true`，与 `--session-list-cwd` 同义（有 agent 的游标不能与 cwd 同时出现） |
| `[title]` / `[auth]` | sync 是否后台同步标题；method 只用于 `--probe`，serve 不执行交互式登录 |

画像只收敛差异，不写产品名分支；示例见 `profiles/`

## 13 未决

- 跨进程恢复：`session/load` 无 turn 边界，启发式切分不可靠；暂不做。方案与分阶段计划见 `docs/archived/restore.md`
- `fs/*` 与 `terminal/*`：遇到不自带文件与 shell 的 agent 时需要完整语义
- ACP v2：schema 已含 v2 模块，协议仍是 draft；桥锁 v1
- registry 自动发现：分发能力
- 运行时切换 agent：一个桥进程只带一个 agent，多实例由前端侧配置
- `subagents`：OpenCode 有 fork 但没有子代理展示通道，等前端侧有消费方再接
