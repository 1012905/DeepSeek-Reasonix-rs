# 交互请求与挂起

适配器在回合中需要用户决策时发 `request` 事件，用户提交或放弃后走 `ui.response` / `ui.dismiss`；本页还定义权限档位、挂起（`suspend` / `resume`）与退出确认（`exit_request`）

## 1. 请求类型与能力门

`UiRequest.kind` 决定面板形态，也决定能力门；`ui.response` / `ui.dismiss` 的能力由目标请求的类型决定

| `kind` | 能力 | 面板形态 |
| --- | --- | --- |
| `approval` | `interaction.approvals` | 审批 |
| `question` | `interaction.questions` | 问答 |
| `select` | `interaction.questions` | 单选 / 多选 |
| `confirm` | `interaction.questions` | 确认 |
| `form` | `interaction.questions` | 表单 |
| `plan_review` | `interaction.plan_review` | 方案评审 |

## 2. 对象

### `UiRequest`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | `string` | 是 | 会话内唯一，未结算不得复用 |
| `kind` | `approval` / `question` / `plan_review` / `select` / `confirm` / `form` | 是 | 决定面板形态与能力门 |
| `title` | `string` | 是 | 标题，可空串 |
| `body` | `string` | 是 | 正文，可空串 |
| `options` | `UiOption[]` | 是 | 顶层选项；`form` 之外都用它，可为空数组 |
| `custom` | `bool` | 是 | 选项之外是否还能直接回答自由文本 |
| `fields` | `UiField[]` | 否 | 仅 `form` 使用；其他类型省略或空数组 |
| `expires_at_ms` | `u64` | 否 | 绝对毫秒；到点由适配器发 `request_cancelled` |

### `UiOption`

`{id, label, description?, destructive}`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | `string` | 是 | 选项 id，原样回传给 `ui.response` |
| `label` | `string` | 是 | 展示名 |
| `description` | `string` | 否 | 说明，可为 `null` |
| `destructive` | `bool` | 是 | 是否危险操作 |

### `UiField`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | `string` | 是 | 应答对象的键 |
| `label` | `string` | 是 | 字段标签，也是页签上的题头 |
| `kind` | `text` / `multiline` / `bool` / `select` | 是 | 决定值的 JSON 类型 |
| `required` | `bool` | 是 | 是否必填 |
| `default` | 任意 JSON | 否 | 初值，类型随 kind |
| `options` | `UiOption[]` | 否 | `select` 的候选 |
| `placeholder` | `string` | 否 | 输入占位；只给文本与自定义输入行 |
| `max_len` | `u32` | 否 | 文本最大字符数 |
| `multiple` | `bool` | 否 | 仅 `select`：值是 id 数组 |
| `custom` | `bool` | 否 | 仅 `select`：接受 `options` 之外的自由回答 |
| `description` | `string` | 否 | 题面说明，画在选项上方；与 `placeholder` 分开 |

### `PermissionState` / `PermissionMode`

`PermissionState` 是 `SessionMeta.permission` 的形状，声明 `interaction.permission` 时应给出

| 对象 | 字段 | 说明 |
| --- | --- | --- |
| `PermissionState` | `{mode, modes: PermissionMode[]}` | `mode` 是当前档位 id，`modes` 是全部可选档位，顺序即展示顺序 |
| `PermissionMode` | `{id, label, description?}` | `id` 原样回传给 `permission.set`，`label` 是展示名（兜底）；档位集合由适配器定义，前端不枚举，只对认识的 id 本地化 |

## 3. 应答值

- `approval` / `question` / `select` / `confirm` / `plan_review`：值是选中 `UiOption.id`；没有选中时为 `null`
- 以上类型在 `custom` 为 true 时，有反馈文本则值为 `{"option":"yes","feedback":"..."}`，反馈为空则仍是 id
- `form`：对象，键是字段 id；`text` / `multiline` 为字符串，`bool` 为布尔
- `select` 字段：`multiple` 为 false 时是选项 id 字符串或自由回答原文，为 true 时是数组，元素同上；空串与空数组都表示「没答」
- 前端只校验 `form` 的必填、未知字段、类型、`select` 候选与 `max_len`；其他类型原样透传

## 4. 请求生命周期

1. 适配器发 `request`，分配唯一 id
2. 前端排队展示；同一会话可以有多条未结算请求
3. 用户提交 → `ui.response`；前端收起底部面板，把请求标成「等待适配器确认」
4. 适配器回 `null`，随后发 `request_resolved`；前端把请求条目标成已应答
5. 用户放弃 → `ui.dismiss`；适配器回 `null`，随后发 `request_cancelled`（通常 `dismissed`）
6. 适配器自己撤回 → `request_cancelled`，无需等前端应答
7. `session_rewound` / `session_removed` / `session.interrupt` 都会让该会话的未结算请求失效，适配器应成对发 `request_cancelled`
8. 回放按同一生命周期重建：`request` 后跟 `request_resolved` 或 `request_cancelled`，没有结算事件的请求在新前端里仍是待处理

`request` 带 `expires_at_ms` 时，到点由适配器发 `request_cancelled` 的 `timeout`；前端不自行超时

## 5. 方法

### `ui.response`

能力：由请求类型决定（见第 1 节） ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `request` | `string` | 是 | 目标请求 id |
| `value` | 任意 JSON | 是 | 应答值，形状见第 3 节 |

**规则**

- 只表示收到，结算以 `request_resolved` 为准

**拒绝** 未知请求、已结算请求

### `ui.dismiss`

能力：同 `ui.response` 的能力门 ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `request` | `string` | 是 | 目标请求 id |

**规则**

- 用户放弃，不带答案；表单字段校验不适用
- 适配器取消或拒绝并发 `request_cancelled`
- 前端不校验字段、不等事件才收面板

### `permission.set`

能力：`interaction.permission` ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `mode` | `string` | 是 | 来自该会话 `permission.modes` 的 id |

**规则** 生效以 `session_updated.meta.permission` 为准

**拒绝** 未知档位 → `-32602`

## 6. 事件

### `request`

作用域：会话 ｜ 能力：按 `request.kind` 判定（见第 1 节）

负载 `{session: string, request: UiRequest}`

- `request.id` 会话内唯一，可多条未结算，进入回放

### `request_resolved`

作用域：会话 ｜ 能力：无

负载 `{session: string, request: string, value}`

- 对 `ui.response` 的最终确认，`value` 通常原样回传

### `request_cancelled`

作用域：会话 ｜ 能力：无

负载 `{session: string, request: string, reason}`

| `reason` | 含义 |
| --- | --- |
| `dismissed` | 用户放弃 |
| `superseded` | 被新状态取代（打断、回退等） |
| `timeout` | 到 `expires_at_ms` |
| `session_stopped` | 会话停止 |
| `adapter_shutdown` | 适配器关闭 |

### `suspend` / `resume` / `exit_request`

三者都是全局事件，不进回放；适配器必须声明对应能力（`suspend` / `resume` 归 `interaction.suspend`，`exit_request` 归 `interaction.exit`），未声明就发按协议错误丢弃，不杀进程

| kind | 负载 | 字段说明 |
| --- | --- | --- |
| `suspend` | `{id, title?, text}` | 前端进入挂起态：全屏遮罩、加载圈与适配器文案，输入全部屏蔽；同 `id` 重发只更新文案，新 `id` 替换当前挂起 |
| `resume` | `{id}` | 解除 `id` 匹配的挂起或退出确认，迟到或未知 `id` 忽略 |
| `exit_request` | `{id, title?, text}` | 前端弹出退出确认，只有确认按钮；确认后走正常退出路径 |

**规则**

- 挂起期间适配器事件继续消费，前端只锁输入；`title` / `text` 是纯文本，保留换行，按钮由前端本地化
- 挂起与退出确认期间前端不展示 toast，也不发终端通知
- `resume` 只解除 `id` 匹配的那一个挂起或退出确认；`exit_request` 还能被 id 匹配的 `resume` 撤回（服务在对话框期间回来了），用户确认则按正常退出路径发 `shutdown` 并结束
