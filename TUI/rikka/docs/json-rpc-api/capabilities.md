# 能力目录与门控

能力是适配器在 `initialize` 里自报的扁平字符串数组，前端据此决定发哪些方法、画哪些入口；本页是能力表的唯一真源，也是方法/事件门控规则的归属地

## 1. 声明与解析

- 声明集应与实现一致，否则前端会按声明发出适配器实际不支持的调用
- 未知 id 忽略并记诊断；重复项折叠
- 硬前置不生效的能力整条不生效（`Blocked`）；软前置缺失的能力保留（`Degraded`）
- `planned` 能力永不生效（表中作用标注「计划中」的条目）

## 2. 能力表

「域」列链接到该能力的归属模块

| 能力 | 域 | 作用 | 前置 |
| --- | --- | --- | --- |
| `chat.stream` | [chat](./chat.md) | 流式助手正文与回合生命周期；`prompt` 的必要条件 | — |
| `chat.reasoning` | [chat](./chat.md) | `thinking` 内容块 | — |
| `chat.tools` | [chat](./chat.md) | `tool_call` / `tool_result` 内容块 | — |
| `chat.diff` | [chat](./chat.md) | `diff` 内容块 | — |
| `chat.images` | [chat](./chat.md) | `image` 内容块；`blob.get` 的下行入口 | — |
| `prompt.send` | [chat](./chat.md) | `prompt` 方法 | — |
| `prompt.delivery` | [chat](./chat.md) | `delivery` 取 `follow_up` / `interrupt` | `prompt.send` |
| `prompt.attachments` | [chat](./chat.md) | 附件入站：`blob.put` 与 `prompt.attachments`；回显与重放走 `blob.get` | `prompt.send` |
| `tasks.todos` | [status](./status.md) | `todos` 事件与待办条 | — |
| `tasks.subagents` | [status](./status.md) | `subagents` 事件 | — |
| `goal.state` | [goal](./goal.md) | `goal` 事件、状态行芯片与 `/goal` 看状态 | — |
| `goal.control` | [goal](./goal.md) | `goal.set` / `goal.pause` / `goal.resume` / `goal.clear` | `goal.state` |
| `goal.budget` | [goal](./goal.md) | `goal.set.token_budget` 与 `/goal --budget` | `goal.control` |
| `sessions.list` | [sessions](./sessions.md) | `session.list`，启动时恢复会话列表 | — |
| `sessions.create` | [sessions](./sessions.md) | `session.create` | — |
| `sessions.delete` | [sessions](./sessions.md) | `session.delete` | — |
| `sessions.title` | [sessions](./sessions.md) | `session.rename` | — |
| `sessions.interrupt` | [sessions](./sessions.md) | `session.interrupt` | — |
| `sessions.interrupt_keep_queue` | [sessions](./sessions.md) | `session.interrupt` 的 `keep_queue`，为真时保留排队 `follow_up` | 硬：`sessions.interrupt` |
| `sessions.compact` | [sessions](./sessions.md) | `session.compact` | — |
| `sessions.export` | [sessions](./sessions.md) | 会话导出（计划中） | — |
| `sessions.replay` | [sessions](./sessions.md) | `session.attach` 分页回放、缺口修复，也是 `sessions.rewind` 的硬前置 | — |
| `sessions.park` | [sessions](./sessions.md) | 多个会话同时存活，未显示的会话继续推事件 | 软：`sessions.replay` |
| `sessions.switch_running` | [sessions](./sessions.md) | 切到正在运行的会话而不打断 | `sessions.park` |
| `sessions.fork` | [sessions](./sessions.md) | `session.fork` | `sessions.park` |
| `sessions.rewind` | [sessions](./sessions.md) | `session.rewind` | `sessions.replay` |
| `interaction.approvals` | [interaction](./interaction.md) | `approval` 请求 | — |
| `interaction.permission` | [interaction](./interaction.md) | `permission.set`、`SessionMeta.permission` | — |
| `interaction.questions` | [interaction](./interaction.md) | `question` / `select` / `confirm` / `form` 请求 | — |
| `interaction.plan_review` | [interaction](./interaction.md) | `plan_review` 请求 | — |
| `interaction.suspend` | [interaction](./interaction.md) | `suspend` / `resume` 事件：前端挂起并显示加载圈与适配器文案 | — |
| `interaction.exit` | [interaction](./interaction.md) | `exit_request` 事件：前端确认后退出 | — |
| `models.list` | [catalog](./catalog.md) | `models.list`、`SessionMeta.model` | — |
| `models.switch` | [catalog](./catalog.md) | `model.set` | `models.list` |
| `models.effort` | [catalog](./catalog.md) | `effort.set`、`ModelSpec.efforts` | `models.list` |
| `models.edit` | [catalog](./catalog.md) | `model.save`；没有供应商概念时的兜底 | `models.list` |
| `providers.list` | [catalog](./catalog.md) | `providers.list`、`/provide` 管理入口 | — |
| `providers.edit` | [catalog](./catalog.md) | `provider.save`、`provider.remove` | `providers.list` |
| `providers.probe` | [catalog](./catalog.md) | `provider.probe`，探测端点并返回候选模型 | `providers.list` |
| `agents.list` | [catalog](./catalog.md) | `agents.list`、`SessionMeta.agent` | — |
| `agents.switch` | [catalog](./catalog.md) | `agent.set` | `agents.list` |
| `files.complete` | [files](./files.md) | `files.complete`，文件提及补全 | — |
| `files.shared` | [files](./files.md) | 共享文件与附件（计划中） | — |
| `commands.invoke` | [catalog](./catalog.md) | `command.invoke` | — |
| `commands.list` | [catalog](./catalog.md) | `commands.list`，命令面板与帮助 | `commands.invoke` |
| `skills.invoke` | [skills](./skills.md) | `skill.invoke`、`/skill:<name>` 与别名 `/name` | `chat.stream`、`prompt.send` |
| `skills.list` | [skills](./skills.md) | `skills.list`，技能补全与裸 `/skill` 列举（按会话或按目录） | `skills.invoke` |
| `skills.manage` | [skills](./skills.md) | `skill.save` / `skill.remove` / `skill.enabled`，写技能内容与开关 | `skills.list` |
| `skills.mount` | [skills](./skills.md) | `skill.mount`，注册或注销一个外部技能根 | `skills.list` |
| `mcp.list` | [mcp](./mcp.md) | `mcp.list`，读 agent 侧的服务器集合与连接状态 | — |
| `mcp.manage` | [mcp](./mcp.md) | `mcp.apply`，把前端清单整份对齐到 agent | `mcp.list` |
| `mcp.session` | [mcp](./mcp.md) | `session.create` 带下去的 `mcp` 集合；`session.attach` 恢复未载入会话时用同一份清单重连 | `sessions.create` |
| `status.fields` | [status](./status.md) | `status_fields` 事件与状态行 | — |
| `status.usage` | [status](./status.md) | `status_usage` 事件声明统计口径；`reported` 模式还带会话累计 `usage` | — |
| `status.cost` | [status](./status.md) | `Usage.cost_usd` 与成本展示 | `status.fields` |
| `events.timestamp` | [events](./events.md) | 事件信封与回放条目里的 `at_ms` | — |
| `context.inject` | [chat](./chat.md) | `system_prompt` 事件与 `context` 内容块 | — |

## 3. 门控

方法由前端按能力前置检查，不满足就不发；适配器仍应对未声明的调用回 `-32011` 作为防御

### 3.1 方法门

| 方法 | 条件 | 额外要求 |
| --- | --- | --- |
| `session.create` | 带 `model` / `agent` / `effort` | 分别要求 `models.list` / `agents.list` / `models.effort` |
| `session.create` | 带 `mcp` | `mcp.session` |
| `session.attach` | 只在未载入会话上执行恢复；带 `mcp` | `mcp.session`；已载入的会话忽略这份清单 |
| `prompt` | 总是 | `chat.stream` 与 `prompt.send`；非 `steer` 的 `delivery` 还要求 `prompt.delivery` |
| `skill.invoke` | 总是 | `skills.invoke`；它开的回合与 `prompt` 同一套规则，因此还要 `chat.stream` 与 `prompt.send`，非 `steer` 的 `delivery` 同样要求 `prompt.delivery` |
| `blob.get` | 总是 | 两扇门任一可用即可读回：下行图片归 `chat.images`，用户附件的回显与重放归 `prompt.attachments` |
| `blob.put` | 总是 | 只归 `prompt.attachments` |
| `session.attach` | `sessions.replay` 缺失 | 前端不发 `session.attach`，只保留本地投影并提示历史不可用 |
| `goal.set` | 带 `token_budget` | 还要求 `goal.budget` |
| `session.interrupt` | `keep_queue` 为真 | 还要求 `sessions.interrupt_keep_queue` |
| `ui.response` / `ui.dismiss` | 总是 | 能力由请求类型决定，见 [interaction.md](./interaction.md#1-请求类型与能力门) |

### 3.2 硬门事件

适配器从未声明过对应能力就发，前端记一条协议错误并丢弃该事件，但 `seq` 仍然推进：

| 事件 | 要求能力 |
| --- | --- |
| `session_rewound` | `sessions.rewind` |
| `system_prompt`、`content_delta` 的 `context` 块 | `context.inject` |
| `goal` | `goal.state` |
| `suspend` / `resume` | `interaction.suspend` |
| `exit_request` | `interaction.exit` |

`status_usage` 要求 `status.usage`；内容块各自的能力要求见 [chat.md](./chat.md#5-内容块)
