# 回合与内容块

一个会话里的每次执行是一个回合（turn）；本页定义 `prompt` / `session.compact`、`PromptDelivery`、回合事件、`content_delta` 的 13 种内容块与上下文注入

## 1. 投递语义 `PromptDelivery`

| 取值 | 行为 |
| --- | --- |
| `steer` | 插进正在跑的回合；空闲时等同开新回合 |
| `follow_up` | 排在当前回合之后；真正开始时才发 `turn_started` 与 `user_message` |
| `interrupt` | 停掉当前执行与待处理请求，再从这句话开新回合 |

goal 续跑不是用户发言：适配器开一个新回合，在回合里发 `context` 块，`source` 固定为 `goal`（常量 `tui_model::SOURCE_GOAL`）。前端按普通注入处理：正文只留一行入口，全文在轨迹屏，`session.rewind` 也不把它当带用户消息的回合

## 2. 回合规则

- 一个回合从 `turn_started` 开始，以 `turn_completed` 或 `turn_failed` 收尾，只能收尾一次
- 前端把收尾事件当终止事件，即使 `seq` 看起来重复也会补一次（序号规则见 [events.md](./events.md#3-序号)）
- 回合 id 会话内唯一；`follow_up` 可先回未来 id
- 失败回合里已经出现的宿主调用会被标成未送达，不再执行

## 3. 方法

### `prompt`

能力：`chat.stream` + `prompt.send`（非 `steer` 的 `delivery` 还要求 `prompt.delivery`） ｜ 应答：`{turn: string}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 目标会话 |
| `text` | `string` | 是 | 用户正文；`text` 里保留 chip 文字（如 `[图片 #1]`），附件与文字靠适配器自行配对 |
| `delivery` | `PromptDelivery` | 是 | 投递语义，见第 1 节 |
| `attachments` | `BlobRef[]` | 否 | 随这次回合送出的附件；引用必须已经 `blob.put` 推完 |

**应答**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `turn` | `string` | 是 | 回合 id，会话内唯一 |

**规则**

- `attachments` 要先 `blob.put` 推完，引用读不回来整条拒收（见 [files.md](./files.md)）
- `follow_up` 只在回合运行时由前端发出；`interrupt` 在空闲时降级为 `steer`
- `user_message` 在适配器接受时发：`steer` 立即、`follow_up` 回合开始时
- 应答与事件先后不限

**拒绝**

- 语义拒收统一用 `-32000`（含附件引用读不回来）

### `session.compact`

能力：`sessions.compact` ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 目标会话 |
| `delivery` | `PromptDelivery` | 是 | 只在回合运行中有意义：适配器据此决定插队、排队还是先打断当前回合 |

**规则**

- 应答只表示接手，进度走 `compaction` 事件
- 同一 `id` 多帧归并，最后为 `completed` / `failed`
- 自动压缩也走同一事件

## 4. 事件

### `turn_started`

作用域：会话 ｜ 能力：无

负载 `{session: string, turn: string}`

- 一个回合只发一次，前端把该回合排到正文末尾

### `user_message`

作用域：会话 ｜ 能力：无

负载 `{session, turn, text, delivery, attachments?, skills?}`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `turn` | `string` | 是 | 回合 id |
| `text` | `string` | 是 | 实际送进模型的正文；技能触发时只留任务正文 |
| `delivery` | `PromptDelivery` | 是 | 本条消息的投递语义 |
| `attachments` | `BlobRef[]` | 否 | 原样回显 `prompt` 里的引用，不重传字节；缺省为空 |
| `skills` | `string[]` | 否 | 技能触发回显的技能名列表；缺省为空 |

- 记录实际送进模型的正文，回放必须包含
- 空任务触发技能也发本事件
- 只表示本人输入，适配器注入的上下文走 `content_delta` 的 `context` 块

### `content_delta`

作用域：会话 ｜ 能力：按块 kind 判定（见第 5 节）

负载 `{session, turn, seq, block}`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `turn` | `string` | 是 | 回合 id |
| `seq` | `u64` | 是 | 回合内内容序号；与信封 `seq` 不是同一个计数 |
| `block` | `ContentBlock` | 是 | 一个块，形状见第 5 节 |

### `turn_completed`

作用域：会话 ｜ 能力：无

负载 `{session, turn, usage?, ended_at_ms?}`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `turn` | `string` | 是 | 回合 id |
| `usage` | `Usage` | 否 | 可为 `null`；口径见 [status.md](./status.md) |
| `ended_at_ms` | `u64` | 否 | 结束时间；缺省不显示 |

### `turn_failed`

作用域：会话 ｜ 能力：无

负载 `{session, turn, error}`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `turn` | `string` | 是 | 回合 id |
| `error` | `AdapterError` | 是 | 失败原因 |

- 被 `session.interrupt` 打断用 `cancelled`
- 已出现的宿主调用标成未送达

### `compaction`

作用域：会话 ｜ 能力：无

负载 `{session, compaction}`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `compaction.id` | `string` | 是 | 一次压缩的标识；同一 id 多帧原地更新 |
| `compaction.reason` | `manual` / `auto` | 是 | 手动触发或自动触发 |
| `compaction.status` | `running` / `completed` / `failed` | 是 | 进行中、完成或失败 |
| `compaction.summary` | `string` | 否 | 压缩摘要 |
| `compaction.tokens_before` | `u64` | 否 | 压缩前 token 数 |
| `compaction.tokens_after` | `u64` | 否 | 压缩后 token 数 |
| `compaction.error` | `AdapterError` | 否 | 失败原因 |

- 同一 id 多帧归并，实时与回放同一套归并；最后为 `completed` / `failed`

### `system_prompt`

作用域：会话 ｜ 能力：`context.inject`（硬门）

负载 `{session: string, text: string}`

- 整份覆盖，空串清空，不进回合条目
- 适配器从未声明 `context.inject` 就发：前端记一条协议错误并丢弃该事件，但 `seq` 仍然推进

## 5. 内容块

`content_delta.block` 是带 `kind` 判别的对象，一个块只承载一种内容

| kind | 字段 | 说明 |
| --- | --- | --- |
| `text` | `{text}` | 增量追加到文本块；空串合法，前端忽略 |
| `thinking` | `{segment, text, elapsed_ms?}` | 同段按 `segment` 归并；带 `elapsed_ms` 是本段收尾，`text` 是完整文本（可为空，沿用增量）；能力 `chat.reasoning` |
| `tool_call` | `{call_id, name, arguments, key_field?}` | `call_id` 回合内唯一；`arguments` 是原始串，协议不解析；`key_field` 用于卡片摘要；能力 `chat.tools` |
| `tool_result` | `{call_id, output, is_error}` | 按 `call_id` 挂到对应工具卡，对不上落独立条目；同 `call_id` 再发一帧覆盖旧值；能力 `chat.tools` |
| `tool_progress` | `{call_id, text}` | 工具执行中的过程帧，只改写折叠行的结果预览，不改变点色；终态由 `tool_result` 给并取代它；不另起条目；能力 `chat.tools` |
| `diff` | `{call_id?, path, patch, status, additions?, deletions?}` | `patch` 是 unified diff；`status` 为 `added` / `deleted` / `modified`；缺省增删数由前端数；能力 `chat.diff` |
| `image` | `{blob, call_id?}` | 字节不进事件流，走 `blob.get`；`call_id` 缺省为独立图片；能力 `chat.images` |
| `file_ref` | `{path}` | 只给路径，点击交给宿主打开，不保证文件仍存在 |
| `file_content` | `{call_id?, path, text, start_line?, truncated?}` | 工具产出的文件正文；`start_line` 缺省 1；`truncated` 由适配器标记 |
| `notice` | `{code, params}` | 回合内的一条通知行；`code` 稳定，`params` 用于插值 |
| `context` | `{source, text}` | 注入给模型的上下文；协议说明、时间上下文与目标续跑在正文留一行入口，其余只在轨迹屏；能力 `context.inject` |
| `subagent` | `{id, parent_call_id?}` | 子代理声明：登记「这个子代理的活动挂在哪个调用下」，本身不产生可见行；`id` 会话内唯一；能力 `chat.tools` |
| `delegated` | `{delegate, block}` | 归属包装：`block` 发生在 `delegate` 指向的子代理内部。只有上树的工具类块会进子树（工具调用、结果、过程帧），文本与思考以及树里不画的 diff、图片、文件正文丢弃；父卡不在时按顶层落地；能力 `chat.tools` |

### 前端截断

| 对象 | 上限 |
| --- | --- |
| `diff` | 每调用 ≤16 文件、单文件 256 KiB、单调用 1 MiB，保留统计 |
| `file_content` | 单份 256 KiB |
| 子条目结果 | 单块 16 KiB |
| 文本 | 超限同样截断 |

截断处补省略号
