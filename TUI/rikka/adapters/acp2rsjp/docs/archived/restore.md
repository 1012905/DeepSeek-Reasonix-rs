# 会话历史恢复方案

`session.list` 已经能列出 agent 的持久会话，但点开是空的：桥只拿到目录，从没向 agent 要过内容。本文给出完整方案：ACP 侧有什么、现状断在哪、怎么接、分几个阶段落地

## 1 目标与范围

要达成的行为，按 agent 能力三档：

| agent 声明 | 点开旧会话 | 发提示 |
| --- | --- | --- |
| `loadSession` | 显示完整历史 | 接着旧上下文聊 |
| 只有 `sessionCapabilities.resume` | 空历史 + 一条 `history.unavailable` 提示 | 接着旧上下文聊 |
| 两个都没有 | 列表里不出现（`[session] restore = off` 时同样不出现） | —— |

范围外：跨 agent 迁移、分叉/回退、压缩历史的重新生成、历史里的图片重新解码以外的加工

## 2 调研：ACP 侧能给出什么

规范依据是 schema v1.22（`agent_client_protocol_schema`）与 ACP 官方 session-setup 文档

| 方法 | 语义 | 关键约束 |
| --- | --- | --- |
| `session/load` | 恢复会话并回放全部历史 | `MUST` 用 `session/update` 逐条回放，全部发完才应答 load；之后可直接 prompt |
| `session/resume` | 只恢复上下文，不回放 | `MUST NOT` 回放历史，应答即就绪 |
| `session/list` | 列出持久会话 | 条目含 `sessionId` / `cwd` / `title` / `updatedAt`，可带 `nextCursor` 分页 |

能力位：

- `agentCapabilities.loadSession`（bool）：不声明就 `MUST NOT` 调 `session/load`
- `sessionCapabilities.list` / `.resume` / `.delete` / `.close`：按需声明
- 回放内容排除项：live-only 的 `notice` 不回放；`usage_update`（token、成本）不属于会话历史，所以恢复后状态行为空。压缩（compaction）按同样语义回放，需客户端声明 `session.compaction`

回放流的形状：`user_message_chunk` / `agent_message_chunk` / `agent_thought_chunk` / `tool_call` / `tool_call_update` / `plan`，与实时完全一致；`messageId` 可选，是归并消息的唯一线索。整个回放**没有 turn 边界**，但有明确的结束点：`session/load` 的应答

真实 agent（`docs/archived/agents.md`）：OpenCode 2.2.5 声明 load 与 resume，doubao 2.38.4 只声明 load；两者都没在真机上验证过回放形状，P5 补测

## 3 现状：断点在哪

| 位置 | 现状 |
| --- | --- |
| `src/acp/session.rs:41` `load_session` | 封装在，serve 从未调用；`resume_session` 同样 |
| `src/adapter/mod.rs` `AcpCaps` | 只读 delete/close/title，没读 `loadSession` 与 `resume` |
| `src/adapter/session.rs:296` `on_list_done` | 陌生会话登记成壳（空回放、status idle），没有载入状态 |
| `src/adapter/incoming.rs:69` `on_update` | 只认 `acp_sessions` 里有映射且**有活动回合**的会话，回放通知全部丢弃 |
| `src/adapter/emit.rs:12` | 分配 seq、写回放、发通知三位一体，没有“只记录不广播”的通道 |

## 4 决策

| 编号 | 选择 | 理由 / 放弃的方案 |
| --- | --- | --- |
| D1 | **attach 时载入**，prompt 前兜底 | 用户点开就要看历史；只 prompt 时载入会先给一个空窗口。兜底覆盖命令调用等不经 attach 的路径 |
| D2 | 历史**只写回放、不发通知** | 把回放当实时事件发，会让历史回合触发未读/完成提醒，还会让前端把宿主调用当实时执行。前端 attach 页本来就按 `EventOrigin::Replay` 投影（`crates/shell/src/shell/replies.rs:106`、`events.rs:468`），宿主调用不执行 |
| D3 | 历史**合成为回合** | 前端投影按 turn 组织（`projection.rs:451` `ensure_turn`），`user_message` 即可开回合。turn id 用 `state.allocate_turn()`，与实时回合共用计数器，不冲突 |
| D4 | 能力优先级 **load > resume > 不显示** | 有 load 就能拿历史；只有 resume 至少能续聊；都没有则 prompt 也不可靠，列表里留着就是死链 |
| D5 | 已载入会话**不重复 load** | 重复 load 会让历史翻倍；用 `Session.load` 三态挡住 |
| D6 | 载入失败**清空该会话回放并回到未载入** | 半截历史再叠加一次重试会重复；失败原样回给 attach，允许重试 |
| D7 | 时间预算：`load_timeout` 默认 20s，attach 待应答上限 25s | 前端 attach 预算 30s（`crates/adapter/src/lib.rs:71`）。桥内先回，别让前端先超时 |
| D8 | 过滤发生在 **list 结果**里，且只影响未登记会话 | 本进程建过的会话已经载入，不需要 load，不能被能力过滤误伤 |

## 5 协议与前端契约

**协议不改，前端原则上不改**

- `session.attach` 是 request/reply，已有 `cursor` / `limit` / `next_cursor` 分页，异步回包与 `session.create` 同构（`Dispatch::Defer` + 待应答任务）
- 前端 attach 页事件按 seq 去重（`seq <= last_seq` 丢弃，`events.rs:211`），缺口会触发续页修复。所以历史**必须先落在回放里再进分页**，不能先发通知后补页
- 载入可见性由适配器侧的挂起解决：载入超过 900 ms 就发全局 `suspend`（`interaction.suspend`，前端已有全屏挂起界面，输入全部屏蔽），成功、失败或超时按同一个 id 发 `resume`；比阈值快的载入不发，协议与前端都不动
- 历史事件的宿主调用：投影层对 `Replay` 来源不执行，工具卡只展示

唯一还需要留意的前端契约是 attach 预算：载入慢到超过前端预算时，桥内的 25 s 待应答会先回错误，挂起随之解除，不会把用户永远按在框里

## 6 合成模型

回放流 → 适配器事件的规则。同一条消息的连续 chunk 先累积，到边界再发一条，压事件数也压回放字节

| ACP 更新 | 处理 | 发什么 |
| --- | --- | --- |
| `user_message_chunk` | 累积文本 | 边界 flush 成 `user_message`，开新回合 |
| `agent_message_chunk` | 累积文本 | 边界 flush 成 `content_delta(text)` |
| `agent_thought_chunk` | 按 `messageId` 或序号分段累积 | 边界 flush 成 `content_delta(thinking{elapsed:null})` |
| `tool_call` / `tool_call_update` | 复用会话自己的 `ToolBook` | `content_delta(tool_call / tool_result / diff)` |
| `plan` | `plan::todos` | `todos` |
| `available_commands_update` | 更新会话命令缓存 | 不发 |
| `current_mode_update` / `config_option_update` / `session_info_update` | 只更新会话与目录 | 不发：元数据不进历史，标题以本地为准 |
| `usage_update` / `notice` | 丢弃 | 不发（规范：不属于历史） |

边界：下一条 user chunk、下一条非文本内容、`session/load` 应答。收尾统一 `turn_completed(usage: null)`

历史开头就是 agent 内容（没有 user 消息）时，先用 `turn_started` 开一个无用户消息的回合，前端支持这种形状

## 7 状态机与竞态

`Session.load: NotLoaded | Loading | Ready`

| 事件 | 行为 |
| --- | --- |
| attach @ NotLoaded | 发 load/resume，转 Loading，`Dispatch::Defer` |
| attach @ Loading | 复用同一在途任务，多个 attach 等同一个应答 |
| attach @ Ready | 直接读回放分页 |
| load 成功 | 转 Ready；把响应里的 modes/configOptions 并入会话与目录 |
| load 失败/超时 | 清空该会话回放，转 NotLoaded，原样回错误，允许重试；agent 还在推的剩余回放直接丢弃 |
| prompt @ Loading | 排队，Ready 后再发；载入失败则该回合 `turn_failed` |
| prompt @ NotLoaded | 先载入再发（兜底路径） |
| delete @ Loading | 记 tombstone，结果丢弃，等待中的 attach 回 `unknown session`；不改删会话的既有语义 |
| 改名/切换 @ Loading | 本地立即生效，`set_title` / `set_config_option` 照旧下发 |

历史回合期间 `active_turn` 保持为空，实时回合照旧用它；合成器自己持有当前历史回合，靠 `restore` 上下文区分，不改 `turn.rs` 的语义

## 8 阶段计划

每阶段横向切齐：ACP 客户端、适配器服务层、bridge 映射、profile/CLI、测试、文档。任何一阶段结束时程序都是可用状态，不留桩

状态：P1–P4 已落地，P5 待做

### P1 能力探测与列表可恢复性（已落地）

- ACP 客户端：`AcpCaps` 增加 `load`（`agentCapabilities.loadSession`，typed bool）与 `resume`（`sessionCapabilities.resume`，typed `Option`），都不需要读原始 JSON
- 适配器：`Session.load` 三态；`attach` 对 NotLoaded 回业务错误 `session history is not loaded yet`（先让“死链”变成“明确不可用”）
- 列表：陌生会话按能力过滤，两种能力都没有就不返回；本地已登记的会话不受影响；过滤命中时 stderr 记一行，附 `--session-list local` 提示
- profile/CLI：`[session] restore = auto|off`，off 等价于“按最低能力过滤”
- 测试：有能力/无能力两种 fixture 的列表；本地会话不被过滤；attach 未载入的错误码
- 文档：design §4.2 / §5、README、INDEX

### P2 resume 路径（已落地）

- ACP 客户端：`Job::Resume`，用剩余预算；`resume_session` 现在收显式超时
- 适配器：`LoadState::Loading`；attach 对 NotLoaded 且无 load、有 resume 的会话发 resume → Ready → 空历史分页；成功后在会话内发一条 `notice(history.unavailable)`；首个 attach 的应答带它；resume 应答里的 `modes`/`configOptions` 并入会话与目录（与建会话同一套归一）
- 竞态：并发 attach 记进 `load_waiters` 复用同一任务；prompt 入 `queued`，Ready 后由 `start_next_queued` 启动；失败时排队回合补 `turn_failed`；delete 摘掉待应答任务并让等待者回未知会话
- 测试：resume 成功/失败后重试/重复 attach 不重发/prompt 在 Loading 期间排队
- 文档

### P3 load 与历史合成（核心，已落地）

- ACP 客户端：`Job::Load` 用 `call_marked` 拿响应标记；`load_timeout` 可配（`--load-timeout-ms` / `[timeouts] load_ms`，默认 20s）
- 适配器：`State.restores` 存每会话合成缓冲，`src/adapter/restore.rs` 实现 §6 规则；`emit::replay` 只写回放；`deferred_loads` 在标记追平后才回 attach
- attach：Loading → 等应答 → 读回放分页；Ready 后不再 load；响应里的 modes/configOptions 并入会话与目录，必要时 `capabilities.changed`
- 失败或超时：清空回放与序号（重试从 seq 1 开始）、回到 NotLoaded、错误原样回复
- 测试：多回合历史、工具卡、计划、无 user 开头的历史、大历史触发截断、重复 attach、load 失败后重试、`load` 回放里混入 `usage_update` 被丢弃
- 文档

### P4 边界与预算（已落地）

- 竞态收口：载入中删除（等待者回未知会话、在途任务摘掉）、载入中改名（`title_pinned` 挡住回放里的旧标题）、连续 attach 复用同一任务
- 超时：load 超时回错误并保留重试；迟到回放按「`not_loaded` 且没有实时回合」整条丢弃；`session/cancel` 不能中断 load，只能等超时——写进 design §11
- 预算：attach 待应答 = load 预算 + 5s，启动时若超过前端 30s 预算在 stderr 告警
- prompt 兜底：直接对未载入的会话说话时先 `begin_restore`，回合排队到载入完成（attach 与 prompt 共用同一段载入逻辑）
- 回放预算：同一条消息的 chunk 在合成器里归并，图片历史进会话 blob 缓存，超上限仍走 `replay.truncated`
- 测试：hang load、delete during load、超时后迟到回放、图片历史、prompt 兜底
- 载入可见性：P4 前端仍无指示，P5 定为适配器侧挂起（见 §5）

### P5 真机与文档收口

- 真机 OpenCode 2.2.5、doubao 2.38.4：记录 load 回放形状（messageId、顺序、tool_call 重复度）、耗时、缺失项——本机没有可跑的 agent 环境，待补
- `docs/archived/agents.md` 矩阵加“历史回放”列；`docs/archived/design.md` §1 边界与 §13 未决同步改写（跨进程恢复结案或改写为剩余项）
- 载入可见性：适配器侧挂起——载入超过 900 ms 发 `suspend`，收尾发 `resume`；前端 lifecycle 挂起界面本来就有，不改协议也不改前端
- README 用法与限制

## 9 测试矩阵

| 用例 | fixture | 断言 |
| --- | --- | --- |
| 无能力过滤 | `serve-list-acp.jsonl` 变体（无 load/resume） | 陌生会话不返回，本地会话仍在 |
| resume 成功 | `serve-restore-resume.jsonl` | Ready、空历史、notice、二次 attach 不再 resume |
| resume 失败 | 同上 `expect_error` | attach 回业务错误，状态回 NotLoaded |
| load 回放多回合 | `serve-restore-load.jsonl` | 回合数、user/agent 文本、工具卡、plan 顺序与内容 |
| load 无 user 开头 | `serve-restore-load-agent-first.jsonl` | 先 `turn_started`，内容归该回合 |
| load 失败重试 | `serve-restore-load-error.jsonl` | 首轮错误、回放清空、次轮成功不重复 |
| 截断 | `serve-restore-load-huge.jsonl` | `replay.truncated` notice 与 `first_seq` |
| 超时 | `serve-restore-load-hang.jsonl` | attach 超时错误、可重试 |
| 删除中载入 | 以 `serve-restore-load.jsonl` + 中途 delete | 无残留会话、等待者回 unknown session |
| 丢弃项 | load 回放夹带 `usage_update` / `notice` | 不进回放 |

## 10 风险与未决

- 各 agent 回放形状差异：`messageId` 缺失、user chunk 重复、tool_call 与 update 顺序不同。P5 实测后按画像吸收差异，不写产品名分支
- 超大历史：回放上限（默认 2 万条 / 32 MiB）必然截断，只能提示不能全量；要全量就得先做回放存储换页
- `resume` 的语义风险：用户界面空白但模型带着旧上下文，容易误判“新会话”。用 `notice(history.unavailable)` 明示
- 载入期间用户发消息：只能排队，界面上看到的是“消息已进列表但迟迟没有回复”，需要 P4 定提示方式
- 载入耗时与前端 30s 预算：文本历史回放通常秒级，超大历史才会逼近上限；P5 实测后再决定是否调预算
