# acp2rsjp 架构

ACP 与 agent-tui 适配器线协议之间的桥：对 ACP agent 是 client，对 agent-tui 是 adapter server。一个进程驱动一个 agent 子进程，向上暴露多会话；接入新 agent 只需启动命令与可选画像

文件明细见 [INDEX.md](./INDEX.md)；线协议字段以主仓库 `crates/protocol`、`crates/model` 与 [json-rpc-api](../../../docs/json-rpc-api/README.md) 为准

## 1 边界

做：

- ACP 的 `session/update`、反向请求与会话方法归一成适配器事件、`ui.request` 与命令结果
- 每会话事件日志（seq 与回放）支撑 attach 分页与前端重附着
- 把 agent 的持久会话列表接进 `session.list`；声明 `loadSession` 时把历史回放合成回合
- 用画像吸收 agent 差异；源码不出现产品名分支

不做：

- 不进主仓库 crate：独立二进制，`protocol/` 是线协议类型的独立镜像
- 不伪造 ACP 没有的能力：分叉、回退、压缩、计划审批、文件补全直接回能力错误
- 不实现 ACP 的 `fs/*` 与 `terminal/*`；客户端能力只声明 elicitation form 与会话通知

## 2 两端对位

| 维度 | agent-tui 适配器 | ACP v1 |
| --- | --- | --- |
| 传输 | stdio NDJSON，严格 JSON-RPC 2.0 | 同 |
| 角色 | 纯 server，只收请求与通知 | 双向：agent 也会发请求 |
| 版本 | major 2；major 不同回 `-32010` 并退出 | 锁 v1 |
| 回合 | `prompt` 立即应答 turn id，结果走事件 | `session/prompt` 阻塞到回合结束 |
| 历史 | attach 按 cursor/limit 分页 | `session/load` 一次性推送，无回合边界 |
| 目录 | 全局 models / agents / effort | 会话级 `modes` 与 `configOptions` |

这些差异决定了三处结构：回合必须异步、历史必须本地记账、目录必须从会话提取（启动探测借临时会话，或等首个真实会话）

## 3 分层

| 目录 | 职责 |
| --- | --- |
| `main.rs` | CLI：模式选择（serve / 探针 / 登出）、画像与命令行合并、cwd 与命令解析 |
| `adapter/` | 唯一状态所有者：主循环、握手、分发、会话、回合、请求、回放、图片 |
| `bridge/` | 纯函数与小状态机：update → 内容块、diff、工具卡、目录、表单、用量、命令 |
| `acp/` | ACP client：子进程、传输、id 关联、方法封装与反向应答 |
| `protocol/` | 适配器线协议镜像：模型、方法参数、信封校验 |
| `profile.rs` | TOML 画像 |

依赖单向：`adapter` → `bridge` → `acp`；`profile` 被各层读取，不反向依赖；`protocol` 无内部依赖。`bridge` 不碰连接、seq 与回放，那些只归 `adapter`

## 4 线程与消息

```text
前端 stdin ── reader ─┐
                      ├─→ Msg 队列 ─→ 主循环（唯一状态所有者）──→ Writer ─→ 前端 stdout
ACP stdout ─ reader ──┘                    │
                                           ├─ 控制面 worker：new/list/resume/close/delete/set_*/title
                                           └─ 回合线程：每回合一条 session/prompt
```

- 不用 tokio：状态单所有权，超时用 `recv_timeout` 精确控制
- 主循环每收一条消息、每次 50 ms 空转都跑一次 tick：待应答超时、取消兜底、请求超时、放行闸门
- ACP 写队列有界（256 行）；满时写失败按连接忙处理，不阻塞主循环
- 桥日志与 agent stderr 都走 stderr；stdout 只有协议帧

阻塞调用不占主循环：

- 控制面一条 worker 串行执行 `session/new`、`session/list`、`session/resume`、`close`、`delete`、`set_mode`、`set_config_option`、`set_title`
- `session/load` 可能占满回放预算、启动探测可能卡在慢 agent 上，两者各起线程，不挡后续控制调用
- 提示可能跑几十分钟，每回合一条线程；结果经 `Msg::JobDone` 回主循环

响应标记：ACP 的 prompt / load 响应可能先于最后几条 `session/update` 到达。读线程每分发一个响应就分配单调标记，先把 `Marker` 放进入站通道再唤醒等待者；主循环发现标记还没追平，就把结果压进 deferred 队列，等 `marker_seen` 追上再收尾

## 5 会话

- 本地 id 为 `s-<n>`，与 ACP sessionId 双向映射；回合 `t-<n>`、请求 `r-<n>`、图片 `blob-<n>`
- `session.create` 走控制面：cwd 相对桥 cwd 解析，`session/new` 在 9 s 预算内完成，再在同一预算内应用前端选好的模型 / agent / 等级；余额不足就跳过覆盖项
- 启动探测：前端 `initialize` 后异步 `session/new` 一个临时会话读 `modes` / `configOptions`，让落地页无需等首个会话就能选模型与 agent；初始没报模型时最多等 5 s 的 `config_option_update`（只认整组替换配置项）。有 `session/delete` 能力就在收尾时删掉探测会话；没有的留着，等首个同 cwd 且没带 MCP 的 `session.create` 直接接手，避免每启动一次就在 agent 侧留一个空会话；探测会话不参与 `session.list`。探测失败只记日志，退回首个真实会话提取目录。画像 `[catalog] probe = false` 或 `--no-catalog-probe` 可关闭
- 目录取首个能解析出 models / agents / efforts 的来源（探测会话或真实会话）；探测只在真实会话还没当来源时填空白，真实来源会话被删时换下一个报告选项的会话接手，没有就清空。目录只用于展示与校验，切换仍按会话自己的 option id 下发
- 标题默认 `Session <n>`，首条提示前 32 字替换；用户改名先改本地并钉住，agent 报回同一标题才解除；agent 声明 title 时后台同步，失败只发 notice
- `session.delete` 先删本地并清回放、seq、图片与上行附件，再按 agent 能力调 ACP delete；在途载入作废，等待者回未知会话

### 5.1 列表与恢复

`session.list` 两种来源：`local` 只列本进程的会话表；`acp`（默认）问 agent 的 `session/list`，最多翻 5 页或 500 条，共用同一 deadline

agent 列表的登记规则：

- 本进程建过的沿用原 `s-N`
- 陌生会话只有 `restore = auto` 且 agent 声明 `loadSession` 或 `sessionCapabilities.resume` 时才用 sessionId 登记；否则隐藏并只记一次 stderr
- agent 报错原样透传，桥不补本地表
- 恢复（load / resume）下发会话自己的 `cwd`：建会话时记下，列表带回的用列表值；agent 会核对它与建会话时记录的是否一致，跨目录的会话才恢复得了

```text
not_loaded ──attach / prompt──→ loading ──ok──→ ready
      ↑                            │
      └──────── fail / timeout ────┘
```

- `loading`：attach 记成等待者，prompt 受理后排队；载入完成后按各自游标回页
- 有 `loadSession` 走 `session/load`：回放更新交给合成器，按 user chunk 分段、按内容边界切回合，事件只写回放不发通知；标记追平后补最后一段 `turn_completed`，再回 attach
- 只有 `resume` 的走 `session/resume`：恢复上下文与目录，历史为空，首条应答带 `history.unavailable`
- 失败或超时：清空该会话的回放与 seq，等待者拿原样错误，排队回合补 `turn_failed`，回到 `not_loaded` 可重试；之后迟到的回放尾巴按「未载入且没有实时回合」丢弃
- 兜底：直接对未载入的会话 prompt 时先起载入，回合排队到 `ready`
- 慢载入：超过 900 ms 发全局 `suspend`（`interaction.suspend`，文案「正在恢复会话历史，比预期慢，请稍等…」），前端全屏挂起、吞掉输入；成功、失败或超时按同一个 id 发 `resume`，更快的载入不发

## 6 回合

```text
受理 ─┬─ 空闲 ────→ running ──→ completed / failed / cancelled
      ├─ 忙 ──────→ 队列 ────→ 上一轮收尾后启动
      └─ 未载入 ──→ 队列 ────→ 载入完成后启动
```

- `prompt` 立即应答 turn id，随后发 `session_updated(working)`、`turn_started`、`user_message`（回显附件引用）
- 形状检查：`chat.stream` + `prompt.send` 必填；非 `steer` 还要 `prompt.delivery`
- 同会话串行由 `active_turn` 与 `prompt_inflight` 保证；`interrupt` 插到队列最前；`steer` 无法插入 ACP，按 `follow_up` 排队并发 notice 说明降级
- 并发闸门只延迟 ACP 调用：默认 100，`0` 不设闸门；闸门不为 1 时声明 `sessions.switch_running`。回合已受理，事件照常发
- 终止原因：`end_turn` → `turn_completed`；`cancelled` → `turn_failed(cancelled)`；`refusal` → `turn_failed`；`max_tokens` / `max_turn_requests` → `turn_completed` 加 notice
- 取消：有在途调用就发 `session/cancel` 并等 5 s 宽限；过期本地收尾并标 `prompt_stale`，旧调用仍挡同会话新提示但不再占全局额度，排队回合一并补完整终止记录
- 用户打断与 `interrupt` 投递先撤掉该会话的待应答请求，避免 agent 卡在权限上

## 7 语义映射

### 7.1 入站

| ACP | 适配器 |
| --- | --- |
| `agent_message_chunk` | `content_delta(text)` 或 `content_delta(image)` |
| `agent_thought_chunk` | `content_delta(thinking)`；`messageId` 作 segment，缺失时自增 |
| `tool_call` / `tool_call_update` | 工具卡 upsert，见 7.3 |
| `plan` | `todos` 整表替换 |
| `available_commands_update` | 刷新会话命令缓存，不发事件 |
| `current_mode_update` | 更新 `SessionMeta.agent` 并发 `session_updated` |
| `config_option_update` | 整组替换会话选项，刷新目录与元数据 |
| `session_info_update` | 同步标题；被钉住时不覆盖 |
| `usage_update` | `status_fields`：上下文占用，有 cost 再加一档 |
| `notice` | `notice` 事件 |
| `request_permission` | `ui.request(approval)`，option id 即应答值 |
| `elicitation/create` | `ui.request(form)`，只接扁平 primitive schema；url、数组整条 decline |
| 未知通知 / 请求 | 记 stderr / 回 `-32601` |

### 7.2 出站

| 前端方法 | ACP 动作 |
| --- | --- |
| `session.create` | `session/new`，随后按需 `set_mode` / `set_config_option` |
| `session.attach` | 首次附着未载入会话时 `load` 或 `resume` |
| `prompt` | `session/prompt`（文本 + 图片块） |
| `session.interrupt` | 有在途调用时 `session/cancel` |
| `model.set` / `effort.set` | `session/set_config_option` |
| `agent.set` | 有 `modes` 用 `session/set_mode`，否则按 mode 类 option |
| `command.invoke` | 还原成 `/name args` 走 `session/prompt` |
| `commands.list` | 读 `available_commands_update` 缓存 |
| `session.rename` / `delete` | 本地生效，agent 声明对应能力时后台同步 |
| `shutdown` | 关 agent stdin，超时 kill |

### 7.3 工具卡与 diff

- ACP 的 `content` 每次整组替换且会重发；`bridge::tool` 按 call id upsert，只在跨边界产出块：首次见发 `tool_call`，跨到 completed / failed 发 `tool_result`，diff 与图片各只发一次
- `name` 优先程序名，缺失退回 title；参数用 `raw_input` 紧凑 JSON，`key_field` 按常见键名（path、command、pattern 等）选展示字段
- ACP diff 是 old/new 全文，`bridge::diff` 做行级 LCS 合成 unified patch：剪公共前后缀、3 行上下文切 hunk；超过 2 万行或 LCS 表格超百万格时退化成整段替换
- 参数 16 KiB、输出 256 KiB 截断，按字符边界收尾

### 7.4 目录

- `modes` → agents；`configOptions` 按 model / mode / thought_level 分类 → models / agents / efforts；`modes` 与 mode option 二选一，优先 `modes`
- agent 没报 `category` 时按画像里的 option id 别名补
- 思考档挂在模型上：没有模型就不报档位；`default` 是保留档，不写进 `SessionMeta.effort`

## 8 能力

三档声明：

- 握手即声明：对话流、思考、工具、diff、图片、提示、待办、命令、审批、表单、时间戳，以及会话创建 / 回放 / 停放 / 打断 / 标题 / 删除
- 按 ACP 声明：`sessions.list` 要 agent 有 `sessionCapabilities.list`（`local` 来源除外）；`prompt.attachments` 要 `promptCapabilities.image`
- 目录升级：目录齐备后（启动探测或会话报告）补 `models.list`、`models.switch`、`models.effort`、`agents.list`、`agents.switch`；首个 `usage_update` 补 `status.fields`，带 cost 再补 `status.cost`；每次变化只发一份 `capabilities_changed` 快照

约束：

- 未声明能力对应方法回 `-32011`；方法级校验同时检查硬前置，父能力被禁用时子方法一并拒绝
- 画像 `[capabilities] disable` 与 `--disable-capability` 按前缀删除；事件侧同样过滤思考、工具、diff、图片与用量
- 不声明：`sessions.fork`、`sessions.rewind`、`sessions.compact`、`files.complete`、`tasks.subagents`、`status.usage`
- unstable 字段（`sessionCapabilities.title`、`promptCapabilities.image`）按原始 JSON 探测，不打开 schema 的 unstable feature

## 9 事件与回放

- 每会话 seq 从 1 单调递增，单点分配；全局事件不带 seq
- 同一份内容同时进实时通道与回放；`flow.pause` 时先进内存 outbox，`flow.resume` 按序放行
- 回放每会话默认 20000 条或 32 MiB，超限丢最旧并记边界；attach 的 cursor 早于边界时从现存最早一条返回并发 `replay.truncated`
- attach 默认 100 条、上限 500，cursor 是上页最后一条 seq
- 历史回放只写回放不发实时通知，避免历史回合触发未读提醒或执行宿主调用

## 10 大对象

- ACP 图片是内联 base64：解码后按 SHA-256 去重，进会话图片缓存（默认 64 MiB，按写入顺序淘汰，至少留最新一张）
- 事件只带 `BlobRef`；前端按 256 KiB 分片 `blob.get`，`max_bytes = 0` 走默认分片；先查图片缓存再查上行附件
- 上行附件走 `blob.put`：只收图片 MIME，按 offset 连续收块；收齐后核对总长与 sha256；10 分钟没有新块的上传丢弃
- `initialize` 把单张上限与前端 `limits.max_blob_bytes` 取小，应答报收紧后的生效值

## 11 错误与超时

| 来源 | 适配器 |
| --- | --- |
| ACP `-32000`（auth_required） | `Auth`，消息附可用方法 id 与登录提示 |
| ACP `-32800` | `Cancelled` |
| ACP `-32002` | `Internal` |
| 其他 ACP 错误 | 消息含 rate / quota / 429 → `RateLimit`；含 context / token limit → `ContextOverflow`；否则 `Internal` |
| 连接断开 / agent 退出 | `error` 事件加 `exited` |

业务错误统一回 `-32000`，`data.error` 带 `AdapterError`；版本不兼容 `-32010`；缺能力 `-32011`

| 项 | 默认 |
| --- | --- |
| ACP 握手 | 8 s |
| 建会话 / 列表 / 切换 | 9 s（前端命令预算 10 s） |
| 历史回放 | 20 s；attach 待应答再留 5 s，超过前端 30 s 预算会告警 |
| 取消宽限 | 5 s |
| 权限与表单 | 300 s，超时按拒绝 |
| 标题同步 | 3 s |
| 启动探测宽限 | 5 s（初始没报模型时等 `config_option_update`） |
| 关 stdin 等退出 | 2 s，超时 kill |
| 探针认证 | 120 s |

`session/cancel` 不能中断 `session/load`：回放只能等应答或等预算超时。载入慢过 900 ms 会先挂起前端，等这次载入收尾才解除。以上值都可被画像与 CLI 覆盖

## 12 画像

| 段 | 键与语义 |
| --- | --- |
| `[agent]` | command、args、cwd、env；相对 cwd 与带分隔符的 command 按画像目录解析，裸命令走 PATH |
| `[timeouts]` | create_ms、set_ms、cancel_grace_ms、permission_ms、shutdown_grace_ms、auth_ms、load_ms |
| `[limits]` | max_concurrent_turns（0 不设闸门）、replay_max_events、replay_max_bytes、blob_max_bytes、blob_cache_bytes；上限不得为 0 |
| `[capabilities]` | disable：前缀删除，与 `--disable-capability` 合并 |
| `[catalog]` | model_option / mode_option / effort_option：option id 别名，只在 agent 没报 category 时补；probe：启动探测开关，缺省 `true`，`--no-catalog-probe` 可关 |
| `[session]` | list（acp / local）、restore（auto / off）、list_cwd（`session/list` 是否下发 cwd） |
| `[title]` / `[auth]` | sync 是否后台同步标题；method 只用于探针，serve 不执行交互式登录 |

优先级：命令行 > 画像 > 内置默认。画像只收敛差异，不写产品名分支；示例见 `profiles/`

## 13 测试

- `fake-acp-agent` 按 JSONL 脚本回放：`expect` 按方法取步骤并可用 `paramsMatch` / `paramsExact` 校验参数，`on` 可先发通知或反向请求、可 `awaitMethod` 等一个通知，另有 `hang`、`raw`、`exit`
- `tests/protocol.rs`：ACP 客户端层——握手、回合流、权限、超时、坏帧
- `tests/update.rs`：全部 `session/update` 变体的分类
- `tests/conformance.rs`：起真实桥进程走前端协议——会话、列表与恢复、回放、闸门、能力、图片、标题、认证、启动探测与探测会话接手；普通用例带 `--no-catalog-probe`，探测用例单独开启
- `fixtures/` 同时服务协议层与适配器层用例；`cargo test` 全部本地跑完，不依赖真实 agent

## 14 边界

- 跨进程会话恢复只依赖 agent 的 `load` / `resume`；桥不自建持久化
- ACP v2 仍是 draft，桥锁 v1
- 子代理、分叉、回退等要等 ACP 有方法、前端有消费方再接
