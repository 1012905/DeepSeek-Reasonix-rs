# 会话

会话是事件序号、回放与流控的独立单元；本页定义 `SessionMeta`、会话状态、`session.*` 方法与会话生命周期事件。回放机制本身见 [events.md](./events.md)，回合内容见 [chat.md](./chat.md)

## 1. `SessionMeta`

`session_created`、`session_updated` 与 `session.list`、`session.create`、`session.attach`、`session.fork` 的应答都用同一形状，是完整快照，不是增量补丁

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | `string` | 是 | 会话标识，存活期内稳定且唯一 |
| `title` | `string` | 是 | 展示标题，可为空串 |
| `cwd` | `string` | 否 | 工作目录；可省略或 `null` |
| `status` | `idle` / `working` / `waiting` / `error` | 是 | 会话状态 |
| `updated_at_ms` | `u64` | 是 | 最近一次变更的 Unix 毫秒 |
| `model` | `string` | 否 | 当前模型 id；声明 `models.list` 时应给出 |
| `agent` | `string` | 否 | 当前 agent id；声明 `agents.list` 时应给出 |
| `effort` | `string` | 否 | 当前显式思考等级；跟随默认时省略，不要写 `"default"` |
| `permission` | `PermissionState` | 否 | 当前权限档位与可选档位；声明 `interaction.permission` 时应给出 |

### 状态

| 状态 | 含义 |
| --- | --- |
| `idle` | 可接受新 prompt |
| `working` | 有回合在执行 |
| `waiting` | 等待用户交互 |
| `error` | 上一回合失败，下一回合开始时回到 `working` |

## 2. 方法

### `session.create`

能力：`sessions.create`（带 `model` / `agent` / `effort` / `mcp` 另有门，见 [capabilities.md](./capabilities.md#3-门控)） ｜ 应答：`{session: SessionMeta}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `title` | `string` | 否 | 初始标题 |
| `cwd` | `string` | 否 | 工作目录 |
| `model` | `string` | 否 | 初始模型 id |
| `agent` | `string` | 否 | 初始 agent id |
| `effort` | `string` | 否 | 初始思考等级，只作用于这次新建；缺省表示跟随默认档 |
| `mcp` | `McpServerSpec[]` | 否 | 会话级 MCP 集合，只作用于该会话；缺省表示跟随适配器已有的集合 |

**应答**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `SessionMeta` | 是 | 权威快照，解析出的默认 model / agent 应填上 |

**规则**

- 发 `session_created`（建议 seq 1），前端创建成功后附着
- `mcp` 只作用于该会话；目标不支持的传输条目跳过后建会话

**拒绝**

- 未知 `model` / `agent` / 等级 → `-32602`

### `session.list`

能力：`sessions.list` ｜ 应答：`{sessions: SessionMeta[]}`

**参数** 无（`{}`）

**应答**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `sessions` | `SessionMeta[]` | 是 | 全量快照 |

**规则**

- 启动时调用一次，用于恢复会话列表
- 全量快照：应答里没有但命令发出时已知的会话会被前端丢弃

### `session.attach`

能力：`sessions.replay`（恢复未载入会话且带 `mcp` 时另需 `mcp.session`） ｜ 应答：`{session, events, next_cursor?}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 id |
| `cursor` | `string` | 否 | 不透明游标，缺省从 `0` 起；缺口修复时前端把最后已应用 `seq` 的十进制字符串回传，适配器必须接受数字游标 |
| `limit` | `u32` | 否 | 每页上限 |
| `mcp` | `McpServerSpec[]` | 否 | 只在恢复未载入会话时生效：建会话时注入过的集合靠它重连；已载入的会话忽略这份清单 |

**应答**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `SessionMeta` | 是 | 会话快照 |
| `events` | `ReplayEvent[]` | 是 | 回放事件，按 `seq` 升序 |
| `next_cursor` | `string` | 否 | 存在表示还有下一页 |

**规则**

- 只返回 `seq` 大于游标的事件，升序；`next_cursor` 存在表示还有下一页
- 空页合法，但 meta 要一致；`session.id` 错配会丢整页
- 回放与线上同 `seq`；实时事件缓冲去重，终止事件可补发一次
- 分页、缺口修复与 `stream_rebuilt` 后的重来见 [events.md](./events.md#4-回放与缺口修复)

**拒绝**

- 非法 `cursor` → `-32602`
- `limit` 为 0 → `-32602`
- 未知会话

### `session.fork`

能力：`sessions.fork`（硬前置 `sessions.park`） ｜ 应答：`{session: SessionMeta}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 源会话 |
| `at` | `string` | 是 | 分叉边界回合；新会话历史停在该回合，含该回合的用户消息与回复 |

**应答**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `SessionMeta` | 是 | 新建会话的快照 |

**规则**

- 新会话历史含 `at` 该轮，回合标识与正文保留
- `seq` 从 1 独立编号，首帧发 `session_created`
- 前端拿到应答后照常 attach，不复制本地投影

**拒绝**

- `at` 不存在

### `session.rewind`

能力：`sessions.rewind`（硬前置 `sessions.replay`） ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `at` | `string` | 是 | 回退边界回合；该回合及其之后的回合全部删除 |

**规则**

- 事件是唯一权威：适配器先删历史与回放，再发 `session_updated` 与 `session_rewound {session, at}`
- 前端截断投影并回填 `at` 的用户消息
- 只动对话不动文件
- 重排 `seq` 要发 `stream_rebuilt`（见 [events.md](./events.md#5-stream_rebuilt)）
- 该会话的未结算请求失效，适配器应成对发 `request_cancelled`（见 [interaction.md](./interaction.md)）

**拒绝**

- 忙会话、未知回合、`at` 回合没有用户消息

### `session.interrupt`

能力：`sessions.interrupt`（`keep_queue` 为真时另需 `sessions.interrupt_keep_queue`） ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `keep_queue` | `bool` | 否 | 缺省 `false`；为 `true` 时排队中的 `follow_up` 保留并在此后继续 |

**规则**

- 撤待处理请求（`request_cancelled`，通常 `superseded`）
- 以 `turn_failed`（`cancelled`）结束当前回合，并发 `session_updated` 回 `idle`
- 空闲会话调用是合法空操作

### `session.rename`

能力：`sessions.title` ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `title` | `string` | 是 | 新标题，去空白后不能为空 |

**规则** 生效以 `session_updated` 为准，应答不改前端标题

**拒绝** 标题去空白后为空 → `-32602`

### `session.delete`

能力：`sessions.delete` ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |

**规则**

- 以 `session_removed` 为准，前端丢掉该会话全部本地状态
- 适配器先结束在跑回合与待处理请求，不要求逐条取消通知
- 删除后不再发该会话任何事件；该会话的流控计数清零

**拒绝** 未知会话

## 3. 事件

### `session_created`

作用域：会话 ｜ 能力：无

负载 `{meta: SessionMeta}`

- 建议作为新会话第一帧、`seq` 为 1，进入回放

### `session_updated`

作用域：会话 ｜ 能力：无

负载 `{meta: SessionMeta}`

- 整份快照；标题 / 状态 / 模型 / agent / 等级都靠它落地

### `session_removed`

作用域：会话 ｜ 能力：无

负载 `{session: string}`

- 删除后不再发该会话任何事件

### `session_rewound`

作用域：会话 ｜ 能力：`sessions.rewind`（硬门）

负载 `{session: string, at: string}`

- `at` 是第一条被删除的回合；前端保留之前并回填输入框
- 适配器从未声明 `sessions.rewind` 就发：前端记一条协议错误并丢弃该事件，但 `seq` 仍然推进
