# 目标

会话级目标：真源在适配器，前端只持整份快照，不数轮次、不判完成；阶段是四态契约，各家后端把自己的语义映射进来。本页定义 `GoalState` / `GoalProgress`、`goal.*` 方法与 `goal` 事件

## 1. `GoalState`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | `string` | 是 | 适配器内稳定；同 id 的新快照即覆盖上一份 |
| `objective` | `string` | 是 | 目标正文，可为空串 |
| `phase` | `active` / `paused` / `blocked` / `complete` | 是 | 阶段；`blocked` 表示卡在外部条件上（额度、预算这类硬上限） |
| `label` | `string` | 否 | 阶段显示文字覆盖；缺省走前端本地化 |
| `reason` | `string` | 否 | 任意非 `active` 状态的附注：暂停原因、评审判词、完成理由 |
| `progress` | `GoalProgress` | 否 | 缺省表示适配器不报进度，只显示阶段 |

### `GoalProgress`

带 `kind` 判别的对象，两种形态互斥、上限都可以缺

| `kind` | 字段 | 说明 |
| --- | --- | --- |
| `rounds` | `{started: u64, max?: u64}` | 已续跑的轮数；`max` 缺省表示不设上限 |
| `budget` | `{tokens_used: u64, token_budget?: u64, time_used_s?: u64}` | 预算消耗；`token_budget` 缺省表示不设上限 |

### 阶段映射

由适配器负责，前端不猜：`usageLimited` / `budgetLimited` 这类硬上限落 `blocked`，评审判词的阻塞落 `paused` 且把判词写进 `reason`

## 2. 方法

### `goal.set`

能力：`goal.control`（带 `token_budget` 还要 `goal.budget`） ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `objective` | `string` | 是 | 目标正文；空串拒绝 |
| `token_budget` | `u64` | 否 | token 预算 |

**规则** 只表示接手，生效以 `goal` 事件为准；目标长度上限由适配器判

**拒绝** 空 `objective` → `-32602`

### `goal.pause`

能力：`goal.control` ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |

**拒绝** 没有活动目标 → `-32000`

### `goal.resume`

能力：`goal.control` ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |

**规则** 恢复后的续跑算新一轮预算

**拒绝** 没有暂停目标 → `-32000`

### `goal.clear`

能力：`goal.control` ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |

**规则** 清除以 `goal` 空快照为准

**拒绝** 没有目标 → `-32000`

## 3. 事件

### `goal`

作用域：会话 ｜ 能力：`goal.state`（硬门）

负载 `{session: string, goal}`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `goal` | `GoalState` | 是 | 整份快照；`null` 即清除 |

- 适配器从未声明 `goal.state` 就发：前端记一条协议错误并丢弃该事件，但 `seq` 仍然推进

## 4. 续跑注入

goal 续跑不是用户发言：适配器开一个新回合，在回合里发 `context` 块，`source` 固定为 `goal`（常量 `tui_model::SOURCE_GOAL`）；`session.rewind` 不把它当带用户消息的回合。详见 [chat.md](./chat.md#1-投递语义-promptdelivery)
