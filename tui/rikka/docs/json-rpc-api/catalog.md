# 目录与管理面：模型、供应商、代理与命令

四类目录都由适配器自报、前端全量替换；模型与供应商另有管理面（`manage.support` 声明哪些字段可改、哪些操作可用），前端不按适配器名字分支

## 1. 目录对象

### `ModelSpec`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | `string` | 是 | 模型 id |
| `label` | `string` | 是 | 展示名 |
| `provider` | `string` | 否 | 有值时选择器按供应商分节 |
| `description` | `string` | 否 | 说明 |
| `is_default` | `bool` | 否 | 是否默认模型 |
| `efforts` | `string[]` | 否 | 可选思考等级；空表示不可调，`"default"` 一档由前端本地化 |
| `context_window` | `u64` | 否 | 上下文窗口 |
| `max_output_tokens` | `u64` | 否 | 最大输出 token |
| `input` | `string[]` | 否 | 输入类型，如 `text` / `image` |

### `ProviderSpec`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | `string` | 是 | 适配器侧稳定标识，编辑时不可改 |
| `label` | `string` | 否 | 对外显示名；空串表示沿用 `id` |
| `protocol` | `string` | 否 | 协议类型 id；可选项与显示名由 `ProviderSupport.protocols` 给 |
| `base_url` | `string` | 否 | 端点地址 |
| `headers` | `{string: string}` | 否 | 附加请求头 |
| `has_key` | `bool` | 否 | 适配器是否已持有密钥；密钥只回 `has_key`，永不回显 |
| `editable` | `bool` | 否 | 这条供应商是否可以修改，控制单条按钮 |
| `removable` | `bool` | 否 | 这条供应商是否可以删除，控制单条按钮 |
| `models` | `ModelSpec[]` | 否 | 该供应商下的模型目录 |

### `ManageSupport` 及其子结构

| 对象 | 字段 | 说明 |
| --- | --- | --- |
| `ManageSupport` | `{provider?: ProviderSupport, models: ModelSupport}` | `provider` 缺省表示没有供应商概念，只提供模型编辑 |
| `ProviderSupport` | `{create, update, remove, probe, fields: ProviderFields, models: ModelSupport, protocols: [{id, label}]}` | 供应商目录的管理面 |
| `ProviderFields` | `{label, protocol, base_url, headers, api_key}` | 供应商级字段是否可编辑；`api_key` 只支持写入，读取状态看 `has_key` |
| `ModelSupport` | `{create, update, remove, fetch, fields: ModelFields}` | 模型目录的管理面；`fetch` 能否从端点拉取候选模型 |
| `ModelFields` | `{label, context_window, max_output_tokens, input, efforts}` | 模型级字段是否可编辑 |

布尔字段全为 `bool`；`ProviderSupport.protocols` 的元素是 `{id: string, label: string}`

### `ProviderProbeResult`

`provider.probe` 的结果：探测只产出候选，不落配置

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `protocol` | `string` | 否 | 探测推荐的协议 |
| `protocols` | `string[]` | 否 | 同一端点可能接受的其它协议选择；缺省为空 |
| `base_url` | `string` | 否 | 端点归一化后的地址；缺省表示沿用请求里的地址 |
| `models` | `ModelSpec[]` | 否 | 候选模型；缺省为空 |
| `warnings` | `string[]` | 否 | 探测警告；缺省为空 |

### `AgentSpec`

`{id, label, description?, is_default?}`

### `CommandSpec`

`{name, description, args_hint?}`；`name` 不带 `/`，不得占用前端保留名

## 2. 模型与思考等级

### `models.list`

能力：`models.list` ｜ 应答：`{models: ModelSpec[]}`

**参数** 无（`{}`）

**规则**

- 全量替换，空数组合法
- 启动时预取，选择器打开时可能重取

### `model.set`

能力：`models.switch` ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `model` | `string` | 是 | 目标模型 id |

**规则** 生效以 `session_updated.meta.model` 为准

**拒绝** 未知模型 → `-32602`

### `effort.set`

能力：`models.effort` ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `effort` | `string` | 是 | 取值来自当前模型 `efforts`，`"default"` 表示跟随默认档 |

**规则** 生效以 meta 为准，显式默认档时省略 `effort`

**拒绝** 未知等级 → `-32602`

## 3. 供应商与模型管理

### `manage.support`

能力：`providers.list` 或 `models.edit` 任一可用 ｜ 应答：`ManageSupport`

**参数** 无（`{}`）

**规则** 声明哪些字段可改、协议选项与增删能力

### `providers.list`

能力：`providers.list` ｜ 应答：`{providers: ProviderSpec[]}`

**参数** 无（`{}`）

**规则** 全量快照，含模型目录；密钥只回 `has_key`

### `provider.save`

能力：`providers.edit` ｜ 应答：`{provider: ProviderSpec}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `provider` | `ProviderSpec` | 是 | `id` 已存在时修改，否则新建 |
| `api_key` | `string` | 否 | 只写不回读；缺省表示保持原密钥 |

### `provider.remove`

能力：`providers.edit` ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | `string` | 是 | 供应商 id |

**规则** 删除后以适配器应答为准，前端重新拉目录

### `provider.probe`

能力：`providers.probe` ｜ 应答：`ProviderProbeResult`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `provider` | `string` | 否 | 已保存的供应商 id；适配器可据此复用凭据，读不到时按本次参数探测 |
| `protocol` | `string` | 否 | 协议类型 id |
| `base_url` | `string` | 是 | 端点地址 |
| `headers` | `{string: string}` | 否 | 附加请求头 |
| `api_key` | `string` | 否 | 探测用的草稿密钥；缺省时，适配器能复用 `provider` 的已保存凭据就复用，否则按无密钥探测 |

**规则** 只探测不落配置

### `model.save`

能力：`models.edit` ｜ 应答：`{model: ModelSpec}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `model` | `ModelSpec` | 是 | 要保存的模型元数据 |

**规则** 没有供应商概念时编辑单条模型元数据

## 4. 代理

### `agents.list`

能力：`agents.list` ｜ 应答：`{agents: AgentSpec[]}`

**参数** 无（`{}`）

**规则** 全量替换，启动时预取

### `agent.set`

能力：`agents.switch` ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `agent` | `string` | 是 | 目标 agent id |

**规则** 生效以 `session_updated.meta.agent` 为准

**拒绝** 未知 agent → `-32602`

## 5. 命令

### `commands.list`

能力：`commands.list`（硬前置 `commands.invoke`） ｜ 应答：`{commands: CommandSpec[]}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |

**规则**

- 按会话返回，附着后预取一次并缓存；空数组合法

### `command.invoke`

能力：`commands.invoke` ｜ 应答：`{output?}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `command` | `string` | 是 | 命令名，原样回传 `CommandSpec.name`，不带 `/` |
| `args` | `string[]` | 否 | 命令参数 |

**应答**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `output` | `string` | 否 | 可省略或 `null` |

**规则** 命令不是提示词，效果由适配器的事件带来

**拒绝** 未知命令、空命令名、前端保留名
