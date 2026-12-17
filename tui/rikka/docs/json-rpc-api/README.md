# 前端与适配器线协议（JSON-RPC API）

前端（`agent-tui` 的 app + shell）与适配器是两个进程：适配器由前端拉起，stdin/stdout 就是全部通信面。本文档集只定义线协议；Rust 类型在 `crates/protocol`、`crates/model`，机器可读定义是 `schema/message.schema.json` 与 `schema/protocol.schema.json`

协议版本 major 2，共 45 个方法、27 种事件、57 项能力

## 1. 文档写法约定

本组文档按「模块自洽」组织：每个模块文档收齐该域的**能力 → 对象 → 方法 → 事件 → 时序 → 拒绝**，读者不必跨四五个文件拼一个方法的契约；跨模块机制（信封、序号、错误码、能力门控）各只在所属文档定义一次，其余位置只给链接

### 1.1 规范用语

| 用语 | 含义 |
| --- | --- |
| **必须** / **不得** | 硬约束；不满足即协议错误，前端按坏帧处理或适配器必须拒绝 |
| **应** | 正常实现都应做到；前端容忍偏离，但可能降级 |
| **可以** | 可选；省略不影响正确性 |

### 1.2 字段与类型

- 类型列写线类型：`string`、`u64`、`u32`、`bool`、对象名（如 `SessionMeta`）或枚举（写作 `a` / `b` / `c`）
- 必填列为「否」的字段可省略；说明里写「可省略或 `null`」的才接受 `null`，未写明的一律不接受 `null`
- 可选字段缺省与显式 `null` 语义不同的（如 `effort`、`usage`），在说明里单独指出
- 方法名是 `domain.verb`，事件 kind 与能力 id 是 `snake_case` 或点分小写
- 45 个方法全部是前端发起的 request，`params` 是对象；不需要返回值的应答一律 `result: null`，前端不校验内容；字段后的 `?` 表示可选字段

### 1.3 方法块

```text
### `method.name`

能力：`xxx`（条件另需 `yyy`） ｜ 应答：`{field: Type}` 或 `null`

**参数**   表格，无参数写「无（`{}`）」
**应答**   表格，或 `null`（前端不校验内容）
**规则**   生效时点、事件时序、幂等性、与其它方法/事件的关系
**拒绝**   条件 → 错误码；未指明错误码的写条件本身
```

### 1.4 事件块

```text
### `event_kind`

作用域：全局 / 会话（可选会话单独标注） ｜ 能力：`xxx`

负载 `{...}` 字段表 + 规则
```

- 事件负载字段表不重复列 `seq`、`at_ms`、`event` 信封字段，信封见 [events.md](./events.md)
- 会话级事件默认带 `seq` 并进回放，全局事件不带 `seq` 不进回放；例外在事件自己的规则里写

## 2. 模块地图

| 文档 | 模块 | 内容 |
| --- | --- | --- |
| [transport.md](./transport.md) | 传输与帧 | 进程模型、NDJSON 帧、信封规则、坏帧判定、文本安全 |
| [lifecycle.md](./lifecycle.md) | 握手与生命周期 | `initialize` / `shutdown`、版本协商、`Limits`、超时、`initialized` / `capabilities_changed` / `exited` |
| [capabilities.md](./capabilities.md) | 能力目录 | 能力表、前置关系与 `Blocked` / `Degraded`、门控规则、硬门事件 |
| [events.md](./events.md) | 事件通道 | 事件信封、`notice`、序号、回放与缺口修复、`stream_rebuilt`、`flow.pause` / `flow.resume` |
| [errors.md](./errors.md) | 错误 | JSON-RPC 错误码、`AdapterError`、`error` 事件、故障归属 |
| [sessions.md](./sessions.md) | 会话 | `SessionMeta`、状态机、`session.*` 方法与会话事件 |
| [chat.md](./chat.md) | 回合与内容 | `prompt`、`session.compact`、`PromptDelivery`、回合事件、内容块、上下文注入 |
| [interaction.md](./interaction.md) | 交互 | `UiRequest`、应答值、请求生命周期、`ui.response` / `ui.dismiss`、权限档位、挂起与退出确认 |
| [catalog.md](./catalog.md) | 目录与管理面 | 模型、供应商、代理、命令的列举、切换与编辑 |
| [injection.md](./injection.md) | 注入面约定 | MCP 与技能共用的幂等、所有权、持久性约定 |
| [skills.md](./skills.md) | 技能 | `skills.*`、`skill.invoke`、技能注入 |
| [mcp.md](./mcp.md) | MCP | `mcp.list`、`mcp.apply`、会话级注入 |
| [goal.md](./goal.md) | 目标 | `GoalState`、`goal.*`、`goal` 事件 |
| [status.md](./status.md) | 状态与用量 | `Usage`、`todos`、`subagents`、`status_fields`、`status_usage` |
| [files.md](./files.md) | 文件与 Blob | `files.complete`、`BlobRef`、`blob.get` / `blob.put` |

## 3. 阅读路线

- **写一个适配器**：transport → lifecycle → capabilities → errors → sessions → chat →（按需）catalog / interaction / skills / mcp / goal / status / files
- **接前端事件循环**：transport → events → capabilities → sessions / chat / interaction
- **查某个方法或事件**：用下面两张速查表定位模块，再进对应小节

## 4. 速查索引

### 4.1 方法索引

| 方法 | 能力 | 文档 |
| --- | --- | --- |
| `initialize` | 无（首帧） | [lifecycle.md](./lifecycle.md) |
| `shutdown` | 无 | [lifecycle.md](./lifecycle.md) |
| `session.create` | `sessions.create`（带 `model` / `agent` / `effort` / `mcp` 另有门） | [sessions.md](./sessions.md) |
| `session.list` | `sessions.list` | [sessions.md](./sessions.md) |
| `session.attach` | `sessions.replay`（带 `mcp` 另有门） | [sessions.md](./sessions.md) |
| `session.fork` | `sessions.fork` | [sessions.md](./sessions.md) |
| `session.rewind` | `sessions.rewind` | [sessions.md](./sessions.md) |
| `session.interrupt` | `sessions.interrupt`（`keep_queue` 另需 `sessions.interrupt_keep_queue`） | [sessions.md](./sessions.md) |
| `session.rename` | `sessions.title` | [sessions.md](./sessions.md) |
| `session.delete` | `sessions.delete` | [sessions.md](./sessions.md) |
| `prompt` | `chat.stream` + `prompt.send`（非 `steer` 另需 `prompt.delivery`） | [chat.md](./chat.md) |
| `session.compact` | `sessions.compact` | [chat.md](./chat.md) |
| `models.list` | `models.list` | [catalog.md](./catalog.md) |
| `model.set` | `models.switch` | [catalog.md](./catalog.md) |
| `effort.set` | `models.effort` | [catalog.md](./catalog.md) |
| `manage.support` | `providers.list` 或 `models.edit` 任一 | [catalog.md](./catalog.md) |
| `providers.list` | `providers.list` | [catalog.md](./catalog.md) |
| `provider.save` | `providers.edit` | [catalog.md](./catalog.md) |
| `provider.remove` | `providers.edit` | [catalog.md](./catalog.md) |
| `provider.probe` | `providers.probe` | [catalog.md](./catalog.md) |
| `model.save` | `models.edit` | [catalog.md](./catalog.md) |
| `agents.list` | `agents.list` | [catalog.md](./catalog.md) |
| `agent.set` | `agents.switch` | [catalog.md](./catalog.md) |
| `permission.set` | `interaction.permission` | [interaction.md](./interaction.md) |
| `commands.list` | `commands.list` | [catalog.md](./catalog.md) |
| `command.invoke` | `commands.invoke` | [catalog.md](./catalog.md) |
| `skills.list` | `skills.list` | [skills.md](./skills.md) |
| `skill.invoke` | `skills.invoke`（回合规则另需 `chat.stream` + `prompt.send`） | [skills.md](./skills.md) |
| `skill.save` | `skills.manage` | [skills.md](./skills.md) |
| `skill.remove` | `skills.manage` | [skills.md](./skills.md) |
| `skill.enabled` | `skills.manage` | [skills.md](./skills.md) |
| `skill.mount` | `skills.mount` | [skills.md](./skills.md) |
| `mcp.list` | `mcp.list` | [mcp.md](./mcp.md) |
| `mcp.apply` | `mcp.manage` | [mcp.md](./mcp.md) |
| `goal.set` | `goal.control`（带 `token_budget` 另需 `goal.budget`） | [goal.md](./goal.md) |
| `goal.pause` | `goal.control` | [goal.md](./goal.md) |
| `goal.resume` | `goal.control` | [goal.md](./goal.md) |
| `goal.clear` | `goal.control` | [goal.md](./goal.md) |
| `files.complete` | `files.complete` | [files.md](./files.md) |
| `blob.get` | `chat.images` 或 `prompt.attachments` 任一 | [files.md](./files.md) |
| `blob.put` | `prompt.attachments` | [files.md](./files.md) |
| `ui.response` | 由请求类型决定 | [interaction.md](./interaction.md) |
| `ui.dismiss` | 由请求类型决定 | [interaction.md](./interaction.md) |
| `flow.pause` | 无（前端自动发送） | [events.md](./events.md) |
| `flow.resume` | 无（前端自动发送） | [events.md](./events.md) |

### 4.2 事件索引

| kind | 作用域 | 能力门 | 文档 |
| --- | --- | --- | --- |
| `initialized` | 全局 | 无 | [lifecycle.md](./lifecycle.md) |
| `capabilities_changed` | 全局 | 无 | [lifecycle.md](./lifecycle.md) |
| `exited` | 全局 | 无 | [lifecycle.md](./lifecycle.md) |
| `suspend` | 全局 | `interaction.suspend` | [interaction.md](./interaction.md) |
| `resume` | 全局 | `interaction.suspend` | [interaction.md](./interaction.md) |
| `exit_request` | 全局 | `interaction.exit` | [interaction.md](./interaction.md) |
| `session_created` | 会话 | 无 | [sessions.md](./sessions.md) |
| `session_updated` | 会话 | 无 | [sessions.md](./sessions.md) |
| `session_removed` | 会话 | 无 | [sessions.md](./sessions.md) |
| `session_rewound` | 会话 | `sessions.rewind`（硬门） | [sessions.md](./sessions.md) |
| `system_prompt` | 会话 | `context.inject`（硬门） | [chat.md](./chat.md) |
| `turn_started` | 会话 | 无 | [chat.md](./chat.md) |
| `user_message` | 会话 | 无 | [chat.md](./chat.md) |
| `content_delta` | 会话 | 按块 kind 判定 | [chat.md](./chat.md) |
| `turn_completed` | 会话 | 无 | [chat.md](./chat.md) |
| `turn_failed` | 会话 | 无 | [chat.md](./chat.md) |
| `compaction` | 会话 | 无 | [chat.md](./chat.md) |
| `request` | 会话 | 按 `request.kind` 判定 | [interaction.md](./interaction.md) |
| `request_resolved` | 会话 | 无 | [interaction.md](./interaction.md) |
| `request_cancelled` | 会话 | 无 | [interaction.md](./interaction.md) |
| `todos` | 会话 | `tasks.todos` | [status.md](./status.md) |
| `subagents` | 会话 | `tasks.subagents` | [status.md](./status.md) |
| `status_fields` | 会话 | `status.fields` | [status.md](./status.md) |
| `status_usage` | 会话 | `status.usage` | [status.md](./status.md) |
| `goal` | 会话 | `goal.state`（硬门） | [goal.md](./goal.md) |
| `notice` | 可选会话 | 无 | [events.md](./events.md) |
| `error` | 可选会话 | 无 | [errors.md](./errors.md) |

## 5. 校验、联调与演进

- 类型定义以 `crates/protocol`、`crates/model` 为准；`cargo run -p xtask -- schema` 写出两份 schema，`cargo run -p xtask -- schema --check` 校验是否过期
- 非 Rust 适配器直接用 `schema/protocol.schema.json` 生成模型；`schema/message.schema.json` 是信封
- 手工联调：`crates/app/src/bin/shell-repl.rs` 提供无终端驱动；`crates/xtask/examples/protocol-repl.rs` 是纯 NDJSON REPL
- 一致性参考：`crates/mock-adapter`（`mock-adapter --serve`，可 `--profile core`、`--disable <cap>`、`--fault <name>` 注入故障）；`crates/mock-adapter/tests/conformance` 覆盖握手、目录、会话、回合、内容、goal 与管理面
- 同一 major 内只做增量：新增可选字段、新增能力 id 安全，前端忽略未知字段与未知能力 id；新增事件 kind 不安全，旧前端会按坏帧终止，必须 bump major 或确认目标前端已先支持。`suspend` / `resume` / `exit_request` 与 `goal` 按后者处理：目标前端已先支持，旧前端不兼容
- 删除字段、改字段语义、改 kind 名称、改 seq 规则都必须 bump major；适配器也要忽略前端请求里的未知字段，缺必填字段回 `-32602`
- 文档随协议 major 2 维护；字段细节以生成 schema 为准
