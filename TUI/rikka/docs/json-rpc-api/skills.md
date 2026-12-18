# 技能

技能是用户输入 `/skill:<name>`（或别名 `/name`）触发的可复用提示词包；本页定义 `SkillSpec` / `SkillDraft` 与 `skills.*` 方法。注入面的幂等、所有权与持久性约定见 [injection.md](./injection.md)

## 1. 对象

### `SkillSpec`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `name` | `string` | 是 | 用户输入 `/skill:<name>` 的那一段，不带 `/` 与 `skill:` 前缀 |
| `description` | `string` | 是 | 说明，可为空串 |
| `when_to_use` | `string` | 否 | 何时使用；缺省表示没有 |
| `scope` | `project` / `user` | 否 | 注入管理面的元数据，适配器报得出才填 |
| `enabled` | `bool` | 否 | 注入管理面的元数据，适配器报得出才填 |
| `injected` | `bool` | 否 | 是否由前端注入；缺省省略表示 agent 自带 |
| `path` | `string` | 否 | 技能路径，只在排障时展示 |

### `SkillDraft`

`{name, description, body, scope}`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `name` | `string` | 是 | 技能名，同 `SkillSpec.name` |
| `description` | `string` | 是 | 描述 |
| `body` | `string` | 是 | `SKILL.md` 正文，不含 frontmatter |
| `scope` | `project` / `user` | 是 | 落在哪个技能根 |

## 2. 方法

### `skills.list`

能力：`skills.list`（硬前置 `skills.invoke`） ｜ 应答：`{skills: SkillSpec[]}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 否 | 有会话按会话的 cwd |
| `cwd` | `string` | 否 | 没有会话（落地页）按 `cwd`；缺省是适配器自己的 cwd，目录变了重取 |

**规则**

- 会话与目录二选一；附着后预取一次并缓存
- 空数组合法

**拒绝** `session` 给了但不认识仍然拒绝

### `skill.invoke`

能力：`skills.invoke`；它开的回合与 `prompt` 同一套规则，因此还要 `chat.stream` 与 `prompt.send`，非 `steer` 的 `delivery` 同样要求 `prompt.delivery` ｜ 应答：`{turn: string}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `skill` | `string` | 是 | 技能名，原样回传 `SkillSpec.name` |
| `text` | `string` | 是 | 附带的用户任务；允许空串，表示只加载技能 |
| `delivery` | `PromptDelivery` | 否 | 缺省 `steer`；非 `steer` 还要 `prompt.delivery` |

**应答**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `turn` | `string` | 是 | 回合 id |

**规则**

- 回合语义与 `prompt` 相同（见 [chat.md](./chat.md)）
- `user_message` 带 `skills` 回显技能名，空任务也发

**拒绝** 未知技能 → `-32000`

### `skill.save`

能力：`skills.manage` ｜ 应答：`{skill: SkillSpec}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `skill` | `SkillDraft` | 是 | 技能草稿 |

**规则**

- `name` 不存在则新建；已注入过的覆盖描述与正文
- 应答回写后的元数据，`injected` 为 `true`
- 同名的 agent 自带技能、或 `scope` 不被支持：按 `-32000` 拒绝

### `skill.remove`

能力：`skills.manage` ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `name` | `string` | 是 | 技能名 |

**规则** 只删注入过的技能；agent 自带技能按 `-32000` 拒绝

### `skill.enabled`

能力：`skills.manage` ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `name` | `string` | 是 | 技能名 |
| `enabled` | `bool` | 是 | 启用或停用 |

**规则** 只对注入过的技能有效；agent 自带技能按 `-32000` 拒绝

### `skill.mount`

能力：`skills.mount` ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `path` | `string` | 是 | 外部技能根目录 |
| `mounted` | `bool` | 是 | `false` 表示注销该根 |

**规则**

- 同一路径重复挂载幂等

**拒绝** 路径不存在或不是目录 → `-32602`
