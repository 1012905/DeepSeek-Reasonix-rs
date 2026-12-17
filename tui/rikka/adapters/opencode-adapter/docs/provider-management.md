# OpenCode 供应商管理

## 1. 目标

把现有供应商管理屏接到 OpenCode 适配器：读取供应商、增删改供应商与模型、从端点探测候选模型。写操作由适配器直接编辑 `opencode.json(c)`，密钥走 OpenCode 凭据接口，不写配置文件

契约、app、UI、shell 不改，OpenCode 适配器是唯一改动面

不做：

- OAuth 登录与退出
- 内置 `opencode` 供应商和登录型供应商的展示
- 单个模型删除
- 思考档 `efforts` 编辑
- 远程 OpenCode 服务

## 2. 调研结论

- `config.update` 的 `Config.Patch` 只有 `shell` 和 `agents.title.model`，没有供应商写接口，配置文件是唯一写回路径
- 服务监听全局配置目录和 `opencode.json`/`opencode.jsonc`，写完约 1s 自动 reload 并广播 `config.updated`，不需要重启
- `config.get` 返回按优先级排列的 `document` 与 `directory` 条目：能定位全局配置目录、各层供应商定义和实际文件路径
- `provider.list` 只返回当前可用的供应商；配置里声明但不可用的供应商也会因 `activation: enabled` 出现
- `model.list` 对配置模型给出合并后的 `limit`、`capabilities.input`、`variants`
- `credential.list/create/activate/remove` 可用，密钥进 OpenCode 自己的凭据库；`integration.list` 的连接状态可判 `has_key`
- `jsonc-parser` 可保留注释、`$schema`、尾逗号和未改动字段
- 本机实测：服务 2.2.5，`provider.list` 4 条，其中 3 条来自 `~/.config/opencode/opencode.json`；`credential.list` 可用

`HANDOFF.md` 里“API Key 不可写”“需重启/重载”两条结论按上述事实更新

## 3. 设计决策

| 决策点 | 选择 | 理由 |
| --- | --- | --- |
| 列表范围 | 只列配置文档中 `providers` 声明的供应商 | 稳定、都可编辑；`provider.list` 会随密钥状态增删条目 |
| 密钥 | `credential.create`，`integrationID` 用 provider id | 配置不落密钥；删除时只清 key 类凭据，不动 OAuth |
| 写回层 | 定义该供应商的最高优先级可写层；新供应商写全局 | 只覆盖用户实际改的层，不把继承值固化 |
| 写入粒度 | 字段级 diff，只写变化 | 符合“显示生效值、只写差异”的既有要求 |
| 模型范围 | 配置里声明的模型，元数据用 `model.list` 补全 | 继承模型不进入表单，避免整表回写 |
| 模型字段 | `label`、`context_window`、`max_output_tokens`、`input` | OpenCode 可直接表达；`efforts` 先隐藏 |
| 思考档 | `efforts` 不可编辑 | OpenCode 的档位是 `variants`，每档可带自己的 settings，纯名字列表会破坏已有配置 |
| 删除 | 从所有可写层删除，再清 key 凭据 | 避免删了上层又露出下层同名定义 |
| 系统配置 | 只读，不可编辑/删除 | `/etc/opencode`、`%ProgramData%\opencode`、MDM 由管理员维护 |
| 探测 | 首版支持 | OpenAI-compatible / Anthropic / Google 都有 `GET /models` 约定 |
| 协议选项 | 4 项内置 | 覆盖本地网关和主流云 API |
| 失败处理 | reload 校验失败即回滚原文件 | 不留下会让 OpenCode 整套配置失效的文件 |

## 4. 字段映射

| 表单字段 | OpenCode 配置 |
| --- | --- |
| `label` | `providers.<id>.name` |
| `protocol` | `providers.<id>.package` |
| `base_url` | `providers.<id>.settings.baseURL` |
| `headers` | `providers.<id>.headers` |
| `api_key` | `credential`（`integrationID` = provider id） |
| 模型 `label` | `models.<mid>.name` |
| 模型 `context_window` | `models.<mid>.limit.context` |
| 模型 `max_output_tokens` | `models.<mid>.limit.output` |
| 模型 `input` | `models.<mid>.capabilities.input` |

协议映射：

| choice id | label | package |
| --- | --- | --- |
| `openai-compatible` | OpenAI Compatible | `@opencode/ai/providers/openai-compatible` |
| `openai` | OpenAI Responses | `@opencode/ai/providers/openai` |
| `anthropic` | Anthropic Messages | `@opencode/ai/providers/anthropic` |
| `google` | Google Gemini | `@opencode/ai/providers/google` |

读取时兼容旧 npm scope：`@opencode-ai/ai/providers/...` 归一成 `@opencode/ai/providers/...`，`aisdk:` 前缀剥掉

配置形状：

```jsonc
{
  "$schema": "https://opencode.ai/config.json",
  "providers": {
    "local": {
      "name": "Local",
      "package": "@opencode/ai/providers/openai-compatible",
      "settings": { "baseURL": "http://127.0.0.1:8080/v1" },
      "headers": { "X-Team": "platform" },
      "models": {
        "local-1": {
          "name": "Local 1",
          "limit": { "context": 128000, "output": 8192 },
          "capabilities": { "input": ["text"] }
        }
      }
    }
  }
}
```

## 5. 配置层次与写回

- 按 `config.get` 返回顺序合并，后面的层覆盖前面的层
- `owner` 是最后一个定义 `providers.<id>` 的文档；字段级合并只用于显示
- 可写判定：文档有 `path`、文件名是 `opencode.json`/`opencode.jsonc`、不在系统目录、不是 MDM plist
- 新供应商写全局配置：已有 `opencode.jsonc` 优先，其次 `opencode.json`，都没有时新建 `opencode.jsonc`，与 OpenCode `Config.update` 一致
- 编辑已有供应商时，只改 `owner` 文件里的差异叶子；低层已有的字段不复制到高层
- `headers` 是合并语义：只写改动的键，删除键只从 `owner` 删除；低层遗留的同名头无法从 TUI 删除，文档说明
- 模型只做 upsert，不删除；未提交的模型保持原样
- 删除供应商时，从所有可写文档删除 `providers.<id>`，系统层与 MDM 不动；任一层只读时整条删除拒绝，避免删掉可写覆盖后露出下层定义
- 每次写盘前保留原文本，写后轮询 `config.get` 确认 reload；超时或校验失败就写回原文本并报错
- 同一进程内的写操作串行化，避免两个保存互相覆盖

## 6. 模块与数据流

新增：

```text
src/protocol/manage.ts          # 管理面载荷类型，与 crates/model/src/manage.rs 对齐
src/opencode/config-store.ts    # config.get 读取、目录定位、JSONC 编辑、写盘、reload 等待、回滚
src/opencode/provider-config.ts # 供应商/模型分层合并、字段映射、diff 计划、删除计划
src/opencode/manage.ts          # 编排：列表、保存、删除、探测
src/rpc/manage.ts               # 四个 RPC 入口与参数校验
scripts/manage.test.mjs         # 纯函数与本地 HTTP 探测测试
scripts/provider-smoke.mjs      # 隔离服务冒烟：临时 HOME/XDG + 独立端口
```

修改：

- `src/protocol/index.ts` 导出新类型
- `src/adapter.ts` 增加 `providers.list`、`providers.edit`、`providers.probe` 能力位与分派
- `package.json` 增加 `jsonc-parser` 依赖与测试脚本条目
- `docs/INDEX.md`、`HANDOFF.md` 同步

数据流：

```text
providers.list
  config.get ─┬─ 分层合并 providers/models
  provider.list ├─ 生效 name/package/baseURL/headers
  model.list  ─┤─ 生效 limit/capabilities
  integration.list ─ has_key
  └─ ProviderSpec[]

provider.save
  config.get + provider.list + model.list
  → 找 owner 与可写性
  → 字段级 diff（provider + models + headers）
  → jsonc-parser 生成 edits
  → 写盘 → 等 reload → credential.create → 重新读取返回

provider.remove
  → 所有可写文档删 providers.<id>
  → 等 reload → 删 key 类 credential

provider.probe
  → 解析 API Key（草稿 > 已存 key > env）
  → GET <base_url>/models
  → 按协议解析候选
```

## 7. 分阶段实施

### Phase 1 契约类型与能力骨架

- [x] `src/protocol/manage.ts`：`ManageSupport`、`ProviderSupport`、`ProviderFields`、`ModelSupport`、`ModelFields`、`ProtocolChoice`、`ProviderSpec`、`ProviderProbeParams/Result`、`ProviderSaveParams/Result`、`ProviderRemoveParams`
- [x] `manageSupport()`：provider 四操作全开，`models.remove=false`，`fields.efforts=false`，四个协议
- [x] `src/rpc/manage.ts`：先接 `manage.support`；`model.save` 固定回 `-32011`
- [x] `adapter.ts` 增加三个能力位与分派
- [x] 单测：支持矩阵快照、能力位与 `models.edit` 依赖

验收：`npm run build`、`npm run typecheck`、support 单测通过

### Phase 2 配置存储

- [x] `config-store.ts`：读取 `config.get`、`globalDirectory` 定位、可写判定、JSONC 编辑、语法校验、写盘、reload 轮询、回滚、写锁
- [x] 处理缺失文件、`.jsonc` 优先、CRLF、BOM、注释、尾逗号
- [x] 单测：目录定位、编辑保留注释与未知字段、删除键、语法错误中止、CRLF、回滚

验收：Phase 2 单测通过，不接 RPC 也能独立验证

### Phase 3 供应商读取

- [x] `provider-config.ts`：跨层合并 provider/model、owner 与只读判定、运行时元数据补全、`has_key`
- [x] `providers.list`：location 取 `process.cwd()`，与 `models.list` 保持一致
- [x] 单测：两层覆盖、系统层只读、模型 disabled 跳过、header 合并、默认模型标记

验收：真实服务只读调用返回 3 个配置供应商，字段与 `opencode.json` 一致

### Phase 4 保存与密钥

- [x] diff 计划：provider 级字段、header 单键、模型 upsert、清空字段删除叶子
- [x] 新建供应商：完整对象 + 默认 `input: ["text"]`
- [x] `provider.save` 编排：校验 id、拒绝只读、写盘、等 reload、写凭据、返回最新 spec
- [x] 凭据：`credential.create(activate: true)`；同值 key 跳过；不记录、不回传密钥
- [x] reload 超时回滚并报业务错误
- [x] 单测/隔离冒烟：新建、只改 label、只改 limits、header 增删、无操作、只读拒绝、key 写入

验收：隔离服务里新建/编辑/删除一轮，配置文件只出现差异字段

### Phase 5 删除

- [x] `provider.remove`：所有可写层删除、等 reload、清 key 类凭据
- [x] 任一层有只读定义时整条删除拒绝并说明；单测覆盖可写覆盖 + 系统层
- [x] 单测：多层删除、系统层保留、OAuth 凭据保留

验收：删除后 `providers.list` 不再出现，配置文件无残留 key

### Phase 6 探测

- [x] `GET <base_url>/models`，8s 超时、2MB 上限；不跟随重定向，避免鉴权头被转发到其它源
- [x] 鉴权：OpenAI 系 `Authorization: Bearer`，Anthropic `x-api-key` + `anthropic-version`，Google `x-goog-api-key`
- [x] 解析 OpenAI `data[]`/`models[]`、Anthropic `data[]`、Google `models[]`，映射 `context_window`/`max_output_tokens`
- [x] 密钥顺序：草稿 > 已存 key 凭据 > 配置 `env`；401/404/超时返回业务错误
- [x] 单测：本地 HTTP stub 覆盖三种返回与错误

验收：本机 pangu/catpaw 端点能返回候选，错误端点有清晰报错

### Phase 7 真实服务验收

- [x] `scripts/provider-smoke.mjs`：临时 XDG/`OPENCODE_CONFIG_DIR`/`OPENCODE_TEST_HOME`、独立端口拉起 `opencode serve`，不碰用户配置
- [x] 覆盖 list → create → edit → key → probe → remove
- [x] 校验带注释的配置在保存后注释、`$schema`、未知字段都在
- [ ] 校验 reload 超时回滚、只读系统层（单测覆盖计划与拒绝；隔离服务未造只读层）
- [ ] 真实 TUI 里打开设置 → 供应商管理，走一遍表单（需交互终端）

验收：隔离服务全流程通过，用户配置零改动；TUI 手工检查另列

### Phase 8 文档与门禁

- [x] `adapters/opencode-adapter/docs/INDEX.md` 增加文件地图与供应商管理说明
- [x] `HANDOFF.md` 更新 §3 表格、§4 决策、§14 风险，补 P8 实施记录
- [x] `package.json` 测试脚本加入 `manage.test.mjs`
- [x] 全量门禁：`npm run build`、`npm run typecheck`、`npm test`、`cargo run -p xtask -- schema --check`、`cargo run -p xtask -- check`

验收：文档、能力矩阵、HANDOFF 与实现一致，门禁全绿

## 8. 测试矩阵

| 用例 | 断言 |
| --- | --- |
| support 快照 | 四个协议、provider 四操作、`models.remove=false`、`efforts=false` |
| 协议映射 | 四个 id ↔ package 往返，旧 scope 与 `aisdk:` 归一 |
| 全局目录定位 | 从 `directory` 条目取最后一个 `opencode`，缺失时回退 env/home |
| 分层合并 | provider 字段与模型字段按层覆盖，owner 正确 |
| 只读 | 系统层定义不可编辑、不可删除 |
| 模型元数据 | `model.list` 的 limit/input 覆盖配置缺省，disabled 不出现 |
| 新建 | 只写完整对象，模型默认 `input: ["text"]` |
| 编辑差异 | 未改字段不写，改 label/baseURL/header/limit 只写对应叶子 |
| 清空字段 | `context_window=None` 删除 `limit.context` |
| 无操作保存 | 不写盘、不建凭据 |
| 密钥 | `credential.create` 参数正确，同值跳过，返回值只有 `has_key` |
| 删除 | 所有可写层删除，系统层不动，key 凭据清理、OAuth 保留 |
| JSONC | 注释、`$schema`、未知字段、CRLF 保留；语法错误不写盘 |
| reload 失败 | 原文本回滚，业务错误上报 |
| 探测 | 三种响应解析、三种鉴权头、401/404/超时错误 |

## 9. 验收标准

- 设置页出现供应商管理入口，列出配置中声明的供应商；内置 `opencode` 不出现
- 新建供应商后出现在列表，模型目录同步出现新模型
- 编辑供应商只改差异字段，`opencode.json(c)` 的注释与无关字段不变
- 删除后供应商与 key 凭据都消失，模型目录同步
- 系统层供应商只读，保存/删除有明确错误
- `api_key` 只写不读，配置文件和日志里都没有密钥
- 探测返回候选，应用后保存成功
- reload 超时或配置无效时原文件恢复，不留下坏配置
- `npm test`、`typecheck`、`schema --check`、`xtask check` 全绿

## 10. 风险与应对

| 风险 | 影响 | 应对 |
| --- | --- | --- |
| 配置 schema 随 OpenCode 版本变化 | 字段被忽略或配置失效 | 只写 v2 `providers` 字段；写后 reload 校验，失败回滚 |
| 文件监听在 Windows 上延迟 | 保存响应慢或误判失败 | 5s 轮询，超时才回滚；日志记录耗时 |
| 用户同时手改配置 | 覆盖外部修改 | 读后写窗口尽量短；写锁串行；文档提示 |
| `headers` 合并语义 | 删不掉低层同名头 | 只写差异；文档说明删除只影响 owner 层 |
| 系统层覆盖同名供应商 | 编辑无效 | owner 只读时拒绝保存/删除 |
| 旧服务没有 credential 接口 | 密钥保存失败 | 捕获 404，提示升级 OpenCode；不影响无密钥供应商 |
| 探测端点不提供 `/models` | 拉取模型失败 | 报错并保留手动添加模型的路径 |
| `model.list` 不含禁用模型 | 表单看不到 | 配置声明但 disabled 的模型跳过；不支持从 TUI 重新启用 |
| JSONC 非法或有重复键 | 写盘后配置解析失败 | 写前校验语法；重复键按最后值处理；失败回滚 |
| 隔离服务仍读用户数据 | 冒烟污染 | 临时 `HOME`、`OPENCODE_CONFIG_DIR`、独立端口；结束后清理 |

## 11. 回滚

- 代码：按文件回退新增模块与 `adapter.ts`/`package.json` 改动
- 配置：适配器每次写盘保留原文，失败自动回滚；冒烟前额外备份目标文件
- 凭据：冒烟创建的 key 在删除供应商时清理；失败则按 integrationID 手动清理
- 文档：回退 `HANDOFF.md`、`docs/INDEX.md`、适配器 `docs/INDEX.md`

## 12. 文档收尾

- 本文保留为 OpenCode 供应商管理的设计记录，完成后把各 Phase 勾选并补“实施记录”
- `HANDOFF.md` 补 P8：能力、字段映射、差异写回、密钥策略、验收结果
- 适配器 `docs/INDEX.md` 增加 `provider-management.md` 与新增源码文件
- README 的三项能力已勾选，无需改动；如需要补一行 OpenCode 说明

## 13. 实施记录

2026-12-12：Phase 1–8 代码与文档完成，剩余两项手工验收

- 适配器 `npm run build`、`npm run typecheck`、`npm test` 通过；`manage.test.mjs` 14 个用例覆盖支持矩阵、协议归一、JSONC、分层合并、保存/删除计划、probe 解析与 HTTP 失败
- 仓库门禁 `cargo run -p xtask -- schema --check`、`cargo run -p xtask -- check` 通过
- 隔离服务冒烟 `node scripts/provider-smoke.mjs` 通过：临时 `OPENCODE_CONFIG_DIR` / XDG 下拉起 `opencode serve --service`，覆盖空列表 → 新建（含 key、header、模型）→ 编辑（改名、加 header、加模型）→ 用已存 key 探测本地 `/models` → 删除；注释、`$schema`、`theme` 全程保留
- 真实服务只读验证：本机 2.2.5 服务返回 pangu / catpaw / deveco 三条，字段与 `~/.config/opencode/opencode.json` 一致
- 已知边界：`credential.create` 只在隔离服务与本机 2.2.5 验证；删除时凭据清理失败只记录日志，不回滚已删的配置；Windows 配置监听实测约 1s，保存默认等 5s
