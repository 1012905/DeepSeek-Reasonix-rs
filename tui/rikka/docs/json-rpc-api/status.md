# 状态、用量与待办

会话的状态行与侧栏数据全部由适配器推整份快照；本页定义 `Usage` 与 `todos` / `subagents` / `status_fields` / `status_usage` 四种事件。回合收尾带的 `usage` 见 [chat.md](./chat.md)

## 1. `Usage`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `input_tokens` | `u64` | 是 | 输入总量 |
| `cache_hit_tokens` | `u64` | 否 | 缓存命中的输入；只在适配器能给出分项时填，缺省表示未知而不是 0 |
| `cache_miss_tokens` | `u64` | 否 | 未命中缓存的输入（含写入缓存的新 token）；缺省表示未知而不是 0 |
| `output_tokens` | `u64` | 是 | 输出 token |
| `cost_usd` | `f64` | 否 | 成本（美元）；只在声明 `status.cost` 时有意义 |

- `input_tokens` 是输入总量，`cache_hit_tokens` 与 `cache_miss_tokens` 相加应等于它
- 缓存两项缺省表示未知，不要用 0 冒充

## 2. 事件

### `todos`

作用域：会话 ｜ 能力：`tasks.todos`

负载 `{session: string, todos: TodoItem[]}`；整份快照，顺序即展示顺序

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | `string` | 是 | 待办 id |
| `content` | `string` | 是 | 待办正文 |
| `status` | `pending` / `in_progress` / `completed` | 是 | 状态 |
| `active_form` | `string` | 否 | 进行中的展示文案 |

### `subagents`

作用域：会话 ｜ 能力：`tasks.subagents`

负载 `{session: string, subagents: SubagentState[]}`；整份快照

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | `string` | 是 | 子代理 id |
| `parent_call_id` | `string` | 否 | 挂载的父工具调用 |
| `title` | `string` | 是 | 标题 |
| `status` | `running` / `completed` / `failed` | 是 | 状态 |
| `summary` | `string` | 否 | 摘要 |

### `status_fields`

作用域：会话 ｜ 能力：`status.fields`

负载 `{session: string, fields: StatusField[]}`；整份快照，状态行只显示这里给出的字段

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | `string` | 是 | 字段 id |
| `label` | `string` | 是 | 字段标签 |
| `value` | `string` | 是 | 展示值 |
| `tone` | `dim` / `normal` / `accent` / `success` / `warning` / `error` | 是 | 配色语义 |
| `priority` | `u8` | 是 | 裁剪优先级；越大越晚被裁 |

### `status_usage`

作用域：会话 ｜ 能力：`status.usage`

负载 `{session: string, mode, usage?}`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `mode` | `reported` / `accumulate` / `estimate` | 是 | 会话 token 的统计口径 |
| `usage` | `Usage` | 否 | `reported` 模式必带：会话累计总量，不是最后一回合 |

**口径规则**

- `reported`：必须带 `usage`（会话累计总量）；缺 `usage` 时 UI 显示破折号
- `accumulate`：由前端累加 `turn_completed.usage`；只累加已结算回合，有回合缺 `usage` 时结果仍给但标「（部分）」
- `estimate`：由前端按正文估算且缓存项未知；不读适配器 token 数据，缓存命中 / 未命中 / 命中率显示破折号
- 同一会话可重发，后到的覆盖
