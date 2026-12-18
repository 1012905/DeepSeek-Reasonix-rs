# 错误

方法失败走 error response，已开始的异步失败走 `error` 事件或 `turn_failed`；本页定义错误码、`AdapterError` 与故障归属规则

## 1. 错误码

| code | 名称 | 用途 |
| --- | --- | --- |
| `-32700` | parse error | 帧不是合法 JSON；`id` 为 `null` |
| `-32600` | invalid request | 信封非法 |
| `-32601` | method not found | 未知方法 |
| `-32602` | invalid params | 缺字段、类型错、未知 model / agent / 等级、非法 cursor、`limit` 为 0 |
| `-32603` | internal error | 适配器内部错误 |
| `-32000` | business error | 语义拒绝；`data.error` 是 `AdapterError` |
| `-32010` | incompatible version | major 不兼容；`data` 是 `{peer, local}`，随后退出 |
| `-32011` | capability unavailable | 未声明或已失效的能力；`data.error` 是 `AdapterError` |

## 2. `AdapterError`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `code` | `auth` / `rate_limit` / `context_overflow` / `cancelled` / `tool_failed` / `protocol` / `internal` | 是 | 类型化错误码 |
| `message` | `string` | 是 | 展示文本，尽量一句话 |
| `retryable` | `bool` | 是 | 是否值得重试 |
| `session` | `string` | 否 | 错误所属会话 |
| `turn` | `string` | 否 | 错误所属回合 |

## 3. `error` 事件

### `error`

作用域：由 `error.session` 决定 ｜ 能力：无

负载 `{error}`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `error` | `AdapterError` | 是 | 异步错误；不结束当前回合 |

- 带了 `error.session` 就是会话级事件：要 `seq` 并进回放；没带就是全局事件，只更新错误提示
- 方法失败走 error response；已经开始的异步失败用 `error` 事件或 `turn_failed`，不要为同一件事同时发两者

## 4. 归属规则

- `error.message` 不能为空；业务拒绝统一用 `-32000`，前端展示 `message`，用 `code` 做重试与归类
- 未知会话可以按参数错误 `-32602` 拒绝，也可以按业务状态 `-32000` 拒绝；前端一视同仁，只取 `data.error` 或 `message`
- 未声明能力的调用回 `-32011`；`data.error.code` 用 `protocol`，`session` 带上会话（如果有）
- 全局故障（认证、上游不可达）省略 `session` / `turn`，发全局 `error`
- 会话级异步故障带 `session` 并进回放
- 回合级失败用 `turn_failed`（见 [chat.md](./chat.md)）
