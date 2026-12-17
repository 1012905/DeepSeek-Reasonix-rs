# MCP

MCP 服务器的清单意图归前端，适配器只负责把它落到自己的通道上；本页定义 `McpServerSpec` / `McpState` 与 `mcp.list` / `mcp.apply`。注入面的幂等、差异基线与持久性约定见 [injection.md](./injection.md)

## 1. 对象

### `McpServerSpec`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | `string` | 是 | 注入后在 agent 侧的名字，也是差异比较与删除的键 |
| `transport` | `stdio` / `http` / `sse` | 是 | 传输方式；与传输方式对不上的字段忽略 |
| `command` | `string` | 否 | `stdio` 的启动命令 |
| `args` | `string[]` | 否 | `stdio` 的命令参数 |
| `env` | `{string: string}` | 否 | `stdio` 的环境变量 |
| `url` | `string` | 否 | `http` / `sse` 的端点 |
| `headers` | `{string: string}` | 否 | `http` / `sse` 的请求头 |
| `enabled` | `bool` | 否 | 缺省 `true`；`false` 表示登记但不连接 |

### `McpState`

agent 侧的一行投影

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | `string` | 是 | 服务器 id |
| `status` | `connected` / `pending` / `failed` / `disabled` / `needs_auth` | 是 | 连接状态；`pending` 是连上了但工具清单还没就绪 |
| `title` | `string` | 否 | 服务自报的显示标题；报不出就省略 |
| `tools` | `u32` | 否 | 工具数；报不出就省略 |
| `error` | `string` | 否 | 失败原因；报不出就省略 |

## 2. 方法

### `mcp.list`

能力：`mcp.list` ｜ 应答：`{servers: McpState[]}`

**参数** 无（`{}`）

**规则**

- 全量快照，空数组合法
- 只报前端注入的那一份，不列用户在 agent 配置里的服务器

### `mcp.apply`

能力：`mcp.manage` ｜ 应答：`{servers: McpState[]}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `servers` | `McpServerSpec[]` | 是 | 适配器自己管理的那一份的整份快照，缺的即删除 |

**规则**

- 声明式对齐，幂等；差异基线是适配器自己的记账（见 [injection.md](./injection.md)）
- 单条连接失败不整体报错，该行 `status` 为 `failed` 并带 `error`

## 3. 会话级注入

能力 `mcp.session`（硬前置 `sessions.create`）让 `mcp` 集合跟着会话走：

- `session.create` 带 `mcp` 时，集合只作用于该会话；目标不支持的传输条目跳过后建会话（见 [sessions.md](./sessions.md)）
- `session.attach` 恢复未载入会话时带 `mcp`，用同一份清单重连；已载入的会话忽略这份清单
- 不带 `mcp` 时，新建会话跟随适配器已有的集合
