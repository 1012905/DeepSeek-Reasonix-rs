# 智能体团队

会话即代理：每个会话都能派遣、指挥、观察与回应其他会话。编排把这套能力做成与调用通道无关的宿主接口（`tui-orch`），RCIP 的 11 个 `agent_*` 工具是当前唯一生产入口，MCP 壳以后再加

线格式、增量解析与回灌机制见 [RCIP.md](./RCIP.md)，本文只讲编排语义与工具面

## 1. 分层与数据流

| 层 | 位置 | 职责 |
| --- | --- | --- |
| 核心 | `crates/orch`（`tui-orch`） | 策略、拓扑、监听、派遣状态机、上下文树；只依赖 `model`，不碰 IO |
| 宿主 | `crates/app/src/orch/host.rs` | `SessionRead` 对 `&Shell` 的实现、效果执行、命令关联、通知路由 |
| 工具 | `crates/app/src/orch/tools.rs` | 调用体解析、`OrchRequest` 构造、结果 JSON |
| 通知 | `crates/app/src/orch/notices.rs` | 按收件人聚合、渲染注入正文、条数与字节封顶 |
| worker | `crates/app/src/orch/worktree.rs`、`crates/app/src/orch/catalog.rs` | 建分支 worktree、读分支目录；都不在 UI 线程起 git |
| 工具表 | `crates/app/src/host/rcip.rs`、`prompts/agent_*/` | 11 条 `ToolSpec`、brief 过滤与两份文案 |
| 前端 | `crates/shell` | 投影与条目、`submit_orch_event`、回合最后文本 |
| 展示 | `crates/ui` | 宿主卡、注入行、轨迹屏来源 |

```text
调用（RCIP / UI）
  → OrchHost::handle → OrchCore::handle(caller, request, &dyn SessionRead)
  → OrchResponse + Vec<OrchEffect> + Vec<OrchEvent>
  → 宿主执行效果：shell 命令工厂 / worktree worker / 补历史
  → 应答回 settle_reply、已应用事件回 observe
  → 监听命中 → 通知路由 → 注入发起会话 → 新回合
```

- 读走 `SessionRead` 端口，写只产 `OrchEffect`；核心不认识 shell，也不发命令
- 效果由宿主就地执行，立即定性的失败会继续推进核心，直到没有新效果
- 事件只带状态、摘要与最后输出，正文用 `view` / `read` 取

## 2. 名词与状态

- 会话：适配器里的会话，宿主用 `SessionId` 标识
- 父/子：spawn 时传入的父会话是父、新会话是子；RCIP 里父就是调用者。拓扑只在宿主内存
- 继承源：`session.fork` 的源会话，与父节点无关
- 排队：宿主已发出、适配器还没开回合的 `follow_up` 提示词
- 监听：watch 注册；监听者可以是会话或 UI
- 关键事件：回合成功、回合失败、待审批、待回答、会话删除

状态由 `SessionMeta.status`、待处理请求与最近一次终态推导

| 字段 | 取值 | 判据 |
| --- | --- | --- |
| `state` | `running` | 无待处理请求且 `status == working` |
| | `waiting` | 有待处理请求，或 `status == waiting` |
| | `idle` | `status == idle` |
| | `error` | `status == error` |
| `last_outcome` | `completed` / `cancelled` / `failed(code)` | 本进程见过该会话的 `turn_completed` / `turn_failed` |
| `queued` | 列表 | 宿主发出的 `follow_up`，含回合、正文与投递方式 |
| `watchers` | 数量 | 指向该会话的注册，含派遣自动登记的那条 |

范围决定会话调用者能看到与操作到哪些会话；`User` 不受限制，但仍受适配器能力约束

| scope | 含义 |
| --- | --- |
| `children` | 调用者自己加直接派遣的子代理；UI 调用者没有父会话，这一档为空 |
| `frontend` | 本进程启动后看到 `session_created` 的会话，加上自己派遣建出来的 |
| `all` | 启动时 `session.list` 带回的历史，加上 `frontend` |

`visibility` 管读，`operability` 管发、回应、打断与派遣，两者独立配置

## 3. 宿主接口

### 3.1 操作总表

| 操作 | 参数 | 返回 | 能力前置 |
| --- | --- | --- | --- |
| `list` | `scope` | 会话行：id、标题、cwd、状态、终态、模型/agent/权限、父子、排队数、监听数、更新时间 | 无 |
| `get` | `session` | 会话行 + 待处理请求（id、种类、标题、选项/字段）+ 排队 + 监听注册 | 无 |
| `view` | `session`、回合范围、条目种类、截断字节 | 上下文树：回合 → 条目预览，附 `complete` / `gaps` / `loading` | 补历史要 `sessions.replay` |
| `read` | `session`、条目 id 或 id 区间、截断字节 | 条目全文；图片只回引用与元数据 | 无 |
| `send` | `session`、正文、模式、附件 | 先回 `Accepted`，效果结果回 `Sent { turn }` | `prompt.send` + `chat.stream`；非 `steer` 要 `prompt.delivery`；附件要 `prompt.attachments` |
| `respond` | `session`、请求 id、值或放弃 | 先回 `Accepted`，效果结果回 `Responded` | 审批与计划评审要 `interaction.approvals` / `interaction.plan_review`，提问与表单要 `interaction.questions` |
| `interrupt` | `session`、`keep_queue`、`with_children` | 先回 `Accepted`，效果结果回 `Interrupted` | `sessions.interrupt`；`keep_queue` 要 `sessions.interrupt_keep_queue` |
| `spawn` | 派遣规格，见 3.3 | `spawn` id，结果走事件 | `sessions.create` + `prompt.send` + `chat.stream`；继承要 `sessions.fork` + `sessions.park`；覆盖项另计，见 3.3 |
| `watch` | 目标、事件集、模式、次数 | `watch` id | 无 |
| `unwatch` | `watch` id | 空 | 无 |
| `catalog` | 可选会话、可选仓库目录 | 模型、agent、权限档位；有仓库时附分支目录 | 无；`models.list` / `agents.list` 决定能填哪些列表 |

失败码按场景分组，RCIP 侧直接把它当 `status` 的 `code`

| 场景 | 失败码 |
| --- | --- |
| 会话与条目 | `unknown_session`、`not_visible`、`unknown_item`、`invalid_value` |
| 发送 | `queue_unsupported`、`prompt_failed` |
| 回应 | `approval_denied`、`question_denied`、`request_unknown`、`request_busy`、`respond_failed` |
| 打断 | `interrupt_unsupported`、`keep_queue_unsupported`、`interrupt_failed` |
| 监听 | `watch_limit`、`unknown_watch` |
| 派遣 | `spawn_requires_session`、`depth_exceeded`、`child_limit`、`resource_not_allowed`、`inherit_conflict`、`inherit_unsupported`、`missing_target`、`unknown_turn`、`branch_missing`、`branch_exists`、`worktree_failed`、`session_create_failed`、`fork_failed`、`load_failed`、`permission_failed`、`override_failed`、`prompt_failed` |
| 目录 | `not_repo`、`branches_loading`、`catalog_failed` |
| 能力 | `adapter_unsupported` |

`FailureCode` 的 `as_str` 就是对外名称，`detail` 是一句可读原因；RCIP 把前者放进 `status`、后者放进 `text`

### 3.2 发提示词

| 模式 | 运行或等待中 | 空闲 |
| --- | --- | --- |
| `auto`（缺省） | `follow_up` 排队 | `steer` 开新回合 |
| `queue` | `follow_up` | `follow_up`，空闲时折算成 `steer` |
| `steer` | `steer` 插进当前回合 | 等同开新回合 |
| `restart` | `prompt` 的 `delivery = interrupt`：停掉当前执行与待处理请求，立刻从这句话开新回合；排队去留按适配器的 `interrupt` 语义 | 同左，空闲时折算成 `steer` |

- 非 `steer` 的投递要 `prompt.delivery`，缺能力回 `queue_unsupported`
- `respond` 的值形状沿用 `ui.response`，由 `Shell::respond` 校验 `required` 与字段类型；计划评审归审批开关
- 重复应答同一请求回 `request_busy`

### 3.3 派遣

| 字段 | 说明 |
| --- | --- |
| `parent` | 由调用方给；RCIP 固定填发起派遣的会话，`User` 调用直接回 `spawn_requires_session` |
| `prompt` | 子代理首句 |
| `title` | 可选；`session.create` 这条命令不带标题，建完会话补一次改名，失败只留提示；`inherit` 路径忽略 |
| `target` | `Directory { cwd }` 或 `Worktree { repo?, branch, mode: new / existing, base? }` |
| `inherit` | `{ session, at }`，取到 `at` 回合为止的前缀；与 `target` 互斥 |
| `model` / `agent` / `effort` | 可选，命中 `[orch]` 白名单才允许 |
| `permission` | 可选，命中白名单才允许 |

覆盖项的能力前置：create 路径的 model 要 `models.list`、agent 要 `agents.list`、effort 要 `models.effort`；fork 路径的 model 要 `models.switch`、agent 要 `agents.switch`、effort 要 `models.effort`；权限都要 `interaction.permission`

管线

1. 校验：调用者必须是会话（子代理不能再派遣，深度固定 1）；直接子代理与在途派遣合计不超过 `max_children`；资源命中白名单；`target` 与 `inherit` 二选一；继承要 `sessions.fork` + `sessions.park`，有完整投影时预校验 `at`
2. 定 cwd：`Worktree` 交后台 worker 建新分支或复用已有分支；`Directory` 由宿主校验，目录不存在按 `session_create_failed` 收尾
3. 建会话：`session.create { cwd, model, agent, effort }`，或 `session.fork { session, at }`
4. 记父子并挂监听：建会话成功即记拓扑，同时登记父 → 子的常驻异步监听
5. 覆盖：`permission.set` 失败回 `permission_failed`；fork 路径另有 `model.set` / `agent.set` / `effort.set`，失败回 `override_failed`
6. 首句：`prompt { delivery: steer }`
7. 首句被接受后发 `spawned`

校验阶段的拒绝直接作为工具错误返回，没有副作用；进入管线后，任何失败都发 `spawn_failed`，带 `spawn`、失败码与已有 `session`。建会话前失败没有会话可留，建会话后失败保留会话供调用者查看或删除。父会话被删除不级联打断子代理，拓扑记录清理后子会话按根处理；子会话在派遣途中消失，相关派遣以 `prompt_failed` / `load_failed` / `fork_failed` 收尾

### 3.4 打断

| 组合 | 语义 |
| --- | --- |
| `keep_queue = true`，`with_children = false` | 打断当前回合，排队继续 |
| `keep_queue = false`，`with_children = false` | 打断当前回合并清空排队 |
| `with_children = true` | 先打断全部直接子代理，再打断自己；队列策略跟随 `keep_queue` |

`keep_queue = true` 时当前回合以 `cancelled` 收尾、待处理请求照旧撤掉，排队中的 `follow_up` 保留并在之后继续

### 3.5 监听

| 字段 | 说明 |
| --- | --- |
| `watcher` | 由调用方给；RCIP 固定填调用者，`unwatch` 只认自己的注册 |
| `target` | `session` id、`children` 或 `visible` |
| `events` | 事件集，缺省关键事件全集：`turn_completed`、`turn_failed`、`request_pending`、`request_resolved`、`session_removed` |
| `mode` | `async` 或 `blocking`；阻塞监听一次性，命中即 `watch_resolved` |
| `count` | 缺省不限；`Some(n)` 命中 n 次后自动注销；`Some(0)` 等价按同一目标注销 |

- 用户注册上限 64 条；派遣自动登记的父 → 子监听不占这个名额，覆盖关键事件、不限次数
- 手动监听与自动监听覆盖同一次事件时只注入一条：自动监听让位，手动监听按自己的模式照常结算
- `count = 0` 只注销手动注册，不摘自动监听
- `visible` 按调用者的 `visibility` 解析；`children` 只认直接子代理
- 自动监听在子会话建好时就挂，不等首句：首回合事件可能抢在 `PromptAccepted` 之前，晚挂会漏
- 会话消失时，指名监听它的注册与它自己登记的注册一起摘掉
- 监听自己会把自己的事件注入回来，等于自激循环，RCIP 侧直接拒绝

### 3.6 上下文树

条目 id 为 `<turn>:<index>`，工具卡的嵌套子条目追加 `.<n>`；回合内顺序由投影重建保证稳定

| kind | 对应投影条目 |
| --- | --- |
| `user` | 用户消息 |
| `text` | 助手正文 |
| `thinking` | 思考 |
| `tool_call` / `tool_result` | 工具调用与结果 |
| `diff` / `image` / `file_ref` / `file_content` | 文件与媒体条目 |
| `notice` / `request` / `compaction` / `context` / `host_call` | 通知、请求、压缩、注入与宿主调用 |

- `view` 默认最后 20 个回合，上限 200；预览默认截断 4 KiB；`kinds` 缺省全要，空数组也是全要
- 投影缺失或不完整时，有 `sessions.replay` 就排一次只读补历史并返回 `loading`，补完发 `view_ready`
- `read` 接受单条或 id 区间，区间按条目顺序拼接并逐条截断；图片条目只回 `BlobRef`

### 3.7 目录

- `catalog` 回模型、agent 与目标会话的权限档位；给 `repo` 时附分支目录：当前分支、本地、远程与 worktree 列表
- 分支目录由宿主后台读：没读过回 `branches_loading` 并排一次读取，不是仓库回 `not_repo`，读失败回 `catalog_failed`
- 读完成后不发通知：调用方自己重试 `catalog`，快照就在手边；已有可用快照时一次读失败不降级

## 4. RCIP 工具

### 4.1 工具表

`kind` 一律 `text`；`key_field` 只影响宿主卡标题摘要

| 工具 | 操作 | `key_field` | 成功结果 |
| --- | --- | --- | --- |
| `agent_list` | `list` | 无 | 会话行 JSON，最多 50 行 |
| `agent_get` | `get` | `session` | 会话详情 JSON |
| `agent_view` | `view` | `session` | 上下文树 JSON |
| `agent_read` | `read` | `session` | 条目 JSON |
| `agent_catalog` | `catalog` | `session` | 模型、agent、权限与分支目录 JSON |
| `agent_spawn` | `spawn` | `prompt` | `{"spawn":n,"session":"s-2"}`，派遣管线收尾才回 |
| `agent_send` | `send` | `session` | `{"accepted":true,"session":"s-2"}`，受理即回 |
| `agent_interrupt` | `interrupt` | `session` | 同上 |
| `agent_respond` | `respond` | `session` | 同上 |
| `agent_watch` | `watch` | `target` | `{"watch":n}`，`count = 0` 时 `{"unwatched":true}` |
| `agent_unwatch` | `unwatch` | `watch` | `{"unwatched":true}` |

全部阻塞返回：结果没回来之前，发往发起会话的注入都先扣住。读工具与 `watch`/`unwatch` 立即完成，回执随本回合的回灌交付；`agent_spawn` 的结果等管线走完，结果与扣住的事件合成一条提示词一次交付；`send` 三兄弟的受理回执立即回来，之后对方的变化由子代理事件注入。发起会话正跑着一回合时到达的注入同样扣住：回合中间插进去的提示词会排在回灌前面，模型看不到自己刚发起的那批调用的结果。用户发消息视为打断：结果作废、卡片标未送达，扣住的注入在用户消息发出后放行

`agent_send` 不收附件；宿主接口留了 `attachments`，工具面暂时不带

### 4.2 调用体

```json
{"scope": "children"}
{"session": "s-2"}
{"session": "s-2", "offset": 0, "limit": 20, "bytes": 4096, "kinds": ["text", "tool_call"]}
{"session": "s-2", "item": "t-1:3", "bytes": 4096}
{"session": "s-2", "from": "t-1:0", "to": "t-2:4"}
```

- `scope` 缺省 `children`；`limit` 收在 1..=200，`bytes` 收在 1..=65536
- `read` 的 `item` 与 `from`/`to` 二选一，`from`/`to` 必须成对

```json
{"prompt": "实现登录页", "title": "登录页", "cwd": "C:\\work\\app", "model": "m-1", "agent": "build", "effort": "high", "permission": "ask"}
{"prompt": "接着做", "inherit": {"session": "s-1", "at": "t-3"}}
{"prompt": "并行改", "worktree": {"branch": "agent/login", "mode": "new", "base": "main", "repo": "C:\\repo"}}
```

- `cwd` / `worktree` / `inherit` 三者互斥；都不给时落在调用者 cwd，调用者 cwd 未知回 `missing_target`
- `worktree.mode` 缺省 `new`，`base` 缺省 HEAD

```json
{"session": "s-2", "text": "先写测试", "mode": "auto"}
{"session": "s-2", "keep_queue": false, "with_children": false}
{"session": "s-2", "request": "r-1", "answer": "allow"}
{"session": "s-2", "request": "r-1", "dismiss": true}
{"target": "children", "events": ["turn_completed", "turn_failed"], "mode": "async", "count": 3}
{"watch": 3}
{"session": "s-2", "repo": "C:\\repo"}
```

- `send.mode` 缺省 `auto`；发给调用者自己直接回 `invalid_value`
- `respond` 的 `answer` 与 `dismiss` 互斥且必须给一个
- `watch.target` 缺省 `children`；`mode` 缺省 `async`
- `catalog.session` 可选，用于取该会话的权限档位；`repo` 缺省取调用者 cwd，显式 `null` 表示只取模型、agent 与权限

调用体不是 JSON 对象、字段缺失或取值非法，统一 `invalid_value` 加一句可读说明；空调用体按 `{}` 处理

### 4.3 结果与错误

```text
{"sessions":[{...}],"total":12,"truncated":false}
{"session":{"row":{...},"child_sessions":[],"pending":[],"queued":[],"watches":[]}}
{"session":"s-2","complete":true,"gaps":0,"loading":false,"turns":[...]}
{"items":[{"id":"t-1:3","kind":"text","text":"...","truncated":false}]}
{"models":[...],"agents":[...],"permissions":[...],"branches":{...}}
{"spawn":0,"session":"s-2"}
{"accepted":true,"session":"s-2"}
{"watch":3}
{"unwatched":true}
```

- `list` 最多报 50 行并带 `total` / `truncated`
- 结果正文超过 64 KiB 回 `result_too_large`，提示用 `scope` / `limit` / `bytes` 或条目区间缩小范围
- 同步失败一律折回工具结果，不再等事件；`agent_spawn` 校验失败直接回错误码，建会话或首句失败以 `spawn_failed` 收尾，结果同样走阻塞交付

### 4.4 执行路径

```text
ContentBlock::Text → RCIP Stream → HostCall
  → run_host_calls（逐条：解析 → OrchHost::handle_tool_call → 结果 JSON）
  → settle_host_calls 先落全部卡片；派遣受理不落卡，卡片保持执行中
  → 批内有派遣受理：blocking_open 开窗，结果与注入扣住
  → 没有派待在途：按 feedback_for 挑出要送的条目，一次 submit_host_results
  → 全静默则这一轮直接结束，不占自动回灌轮次
```

- 每条调用带一次执行上下文：`Shell`、`OrchHost`、发起会话、调用 id 与发命令的出口
- 写工具执行完立刻 `take_effect_failures`，上一行的失败不会串到下一行
- 读工具不阻塞：`view` 只排补历史，`catalog` 只排分支读取
- `execute` 是同步函数，重活交给 worker；UI 线程只做投影查询与命令构造
- 派遣的 `spawned` / `spawn_failed` 折成宿主结果回到窗口；窗口开着时后续批次的结果也进窗口，最后一条派遣结果到达时关窗交付

### 4.5 清单过滤

brief 只列当前能力与策略都允许的工具；过滤只影响清单，用法工具 `get_<name>_guide_line` 不受影响，改名调用仍可解析

| 工具 | 进清单的条件 |
| --- | --- |
| 5 个读工具、`agent_watch`、`agent_unwatch` | 总是 |
| `agent_spawn` | `sessions.create` + `chat.stream` + `prompt.send`，且 `max_children > 0` |
| `agent_send` | `chat.stream` + `prompt.send` |
| `agent_interrupt` | `sessions.interrupt` |
| `agent_respond` | `respond_approvals` 或 `respond_questions` 打开，且适配器声明对应的 `interaction.*` 能力 |

能力或策略变化后重新 `/rikkatui` 即可刷新清单

## 5. 事件与唤醒

### 5.1 事件

| 事件 | 负载 |
| --- | --- |
| `spawn_progress` | `spawn`、阶段、可选 `session` |
| `spawned` | `spawn`、`session`、`parent` |
| `spawn_failed` | `spawn`、失败码、可选 `session` |
| `state_changed` | `session`、`state`、`last_outcome` |
| `turn_completed` | `session`、`turn`、可选用量 |
| `turn_failed` | `session`、`turn`、失败码、是否 cancelled |
| `request_pending` | `session`、`request`、种类、标题 |
| `request_resolved` | `session`、`request` |
| `view_ready` | `session`、是否完整 |
| `session_removed` | `session` |
| `watch_fired` | `watch`、`watcher`、内层事件 |
| `watch_resolved` | `watch`、`watcher`、内层事件 |

`watch_fired` / `watch_resolved` 自带 `watcher`：命中后注册可能已删除，宿主不能事后反查

### 5.2 通知路由

| 通知 | 触发 | 收件人 |
| --- | --- | --- |
| `spawned` / `spawn_failed` | 派遣收尾 | 发起派遣的会话；RCIP 发起的折成宿主结果回填卡片，其余按事件注入 |
| `watch_fired` / `watch_resolved` | 监听命中或结束 | 监听方会话 |
| `view_ready` | 补历史完成 | 发起过 `view` 且当时确有在途补历史的会话 |
| `effect_failed` | `send` / `interrupt` / `respond` 的写效果最终失败 | 发起写调用的会话 |

- 原始 `turn_completed` / `turn_failed` / `request_pending` / `request_resolved` 只作监听事件的内层负载，不单独投递
- UI 自己的 attach 与分支浮层读取不发事件：前者只让 `loading` 为真，后者顺手把结果记进同一份快照
- `Caller::User` 不投递；收件会话已删除时这一批直接丢弃
- 监听命中的内层事件属于监听者自己时不投递，否则注入会开新回合、新回合完成又命中同一条监听

### 5.3 正文

```text
<system-reminder source="rikkatui.orch">
多智能体事件（2 条）：
- spawn 0 → 会话 s-2 已创建（标题：登录页，cwd：C:\work\app）
- 子会话 s-2 回合 t-1 完成
  最后输出：登录页已完成，测试通过
</system-reminder>
```

- `spawn` 行带 spawn id、会话 id、标题与 cwd；失败行带失败码与「会话已保留」
- `turn_completed` 行带会话与回合，最后输出取该回合最后一条助手正文，截断 2 KiB；投影不可用就不带
- `turn_failed` 行带失败码与是否取消；`request_pending` 行带请求 id、种类、标题与选项 id/label
- `effect_failed` 行带工具名、会话与失败码/原因
- 同一收件人一次最多 8 条、8 KiB，超出补「还有 N 条，请用 agent_list 查看」

### 5.4 注入与归类

- 信封由 `tui-rcip` 的 `orch_event_message` 生成，首尾各占一行，正文原样
- `classify_prompt` 剥掉时间上下文后认这个信封，产出 `PromptKind::OrchEvent`；首尾不闭合按普通提示词
- 投影落 `Context { source: "orch.event" }`，不进 `User`；历史、回退、分叉与落款都不把它当人话
- 注入走 `Prompt`，按会话状态归一：运行中 `FollowUp`、空闲 `Steer`；要 `chat.stream` + `prompt.send`，非 `steer` 还要 `prompt.delivery`
- 不占 `MAX_RCIP_ROUNDS` 的 10 轮配额，注入前把该会话的 `rcip_rounds` 清零；不标 `awaiting_continuation`
- 发起会话正在跑一回合时先扣住：本回合有结果要回灌的，并进那条提示词，结果在前、事件在后；没有结果的，回合收尾后单独注入
- 「正在跑」以投影里没结束的回合为准：适配器不推状态变更，`meta.status` 多数时候停在 `Idle`，拿它当判据等于从不扣留
- 发起会话有阻塞窗口时进窗口，等派遣结果一起交付；用户消息不受影响，直接放行

### 5.5 投递时序

`ui_loop` 每帧在 `drain_events`、应答处理、`settle_loads`、`drain_worktrees`、`drain_branches` 之后调一次 `deliver_orch_notices`：先按收件人聚合，再逐条渲染；随后 `flush_held_events` 放行那些回合已收尾、本回合又没有结果要回灌的扣留注入

外部编辑器阻塞期间也要在回到循环前补一次投递。注入失败只弹错误提示，不回滚已经产生的效果

## 6. 策略与配置

`crates/app/src/config/mod.rs` 的 `[orch]`，坏字段逐项回退，未知键忽略

| 键 | 默认 | 说明 |
| --- | --- | --- |
| `respond_approvals` | `false` | 允许回应审批与计划评审 |
| `respond_questions` | `false` | 允许回应提问与表单 |
| `visibility` | `children` | `children` / `frontend` / `all` |
| `operability` | `children` | 同上，控制发、回应、打断、派遣 |
| `allowed_models` | 空 | 空即禁止覆盖模型 |
| `allowed_agents` | 空 | 空即禁止覆盖 agent |
| `allowed_permissions` | 空 | 空即禁止覆盖权限档位 |
| `max_children` | `999` | 每个调用者的直接子代理上限，含在途派遣；可配范围 `0..=999` |

能力决定接口是否存在，策略决定谁可以用，两层同时满足才放行。`[orch]` 没有总开关：工具是否露出由 `/rikkatui` 的 brief 与 `[inject] rcip_brief` 决定，关掉注入就只是不告诉模型

## 7. 协议面 keep_queue

`session.interrupt` 增加可选 `keep_queue`，缺省 `false`；新增能力位 `sessions.interrupt_keep_queue`，硬前置 `sessions.interrupt`。方法与 schema 见 [json-rpc-api](./json-rpc-api/README.md)

- `keep_queue = true` 时当前回合以 `cancelled` 收尾、待处理请求照旧撤掉，排队中的 `follow_up` 保留并在之后继续
- `prompt` 的 `delivery = interrupt` 语义不变，`restart` 复用它，但不承诺队列；要明确清掉排队就先发 `interrupt { keep_queue: false }` 再发提示词
- 三个真实适配器的队列形态不同：opencode 看 abort 是否清 inbox，reasonix 看 host 是否保留 followup，acp2rsjp 看 `discard_queued` 的调用点。逐条验证通过才声明能力位

## 8. worktree 与分支目录

- `target = Directory` 只校验目录存在；`Worktree { mode: existing }` 先确认本地分支存在，再交给 `fs::resolve` 检出或派生 worktree；该模式不复用已有 worktree 路径，`base` 不参与；分支已被任一检出占用时派生 `<branch>-wt-<n>`，实际分支不回传。`mode: new` 走 `fs::git::create_branch_worktree`：从 `base`（缺省 HEAD，本地或远程引用）建分支并建 worktree，新分支落在第一个空闲路径，add 失败会删掉本次新建的分支
- worktree 根取 `config::worktree_root()`，由 app 传给 fs；`repo` 缺省取派遣者的 cwd；作业超时 30 秒
- `WorktreeError` 三类：`BranchExists`、`BaseMissing`、`Failed(GitError)`；空分支名、分支已存在、起点不在引用里都在碰工作区之前拒绝，分支已存在与起点缺失分别映射 `branch_exists`、`branch_missing`，空分支名按 `worktree_failed` 收尾
- 新分支建好后，宿主把它补进已有的分支目录快照，下一次 `catalog` 不会看到旧集合
- 分支目录读取走独立 worker，超时 5 秒；UI 分支浮层的列表结果也记进同一份快照，两条路共用

## 9. 界面

- 宿主卡与其他 RCIP 工具同一套卡片：标题 `● 工具名(摘要)`（与工具卡共用 `crates/ui/src/cards/call.rs` 的标题语法，摘要不再另起正文行），点色即状态，`key_field` 或载荷首行决定摘要，结果行 `└` 放摘要，载荷还有后续行或摘要被截断时展开铺全文
- 注入折叠成一行 `↳ 上下文注入：多智能体事件`（暗色、缩进 2、不挂竖条），点开铺信封原文；文案键 `chat.orch_event`
- 阻塞交付同一条提示词里有结果段与事件段：结果段不进正文（结果只在工具卡片里看），事件段照旧画多智能体事件行
- 轨迹屏按上下文条目列出，`source` 标 `orch.event`，原文可展开
- 编排没有新增屏或通知中心：`agent_*` 派出来的子代理就是普通会话，用 `agent_list` / `agent_get` 看；工具卡自带的 `children` 树来自适配器原生工具调用，与编排无关

## 10. 边界

- 子代理不能向上发消息；要提问就写在回合输出里，父代理读到后再 `agent_send`
- 深度固定 1：子代理不能再派遣；每个父代理最多 `max_children` 个直接子代理
- 没有 `sessions.replay` 的适配器上父代理读不到子代理正文，`view` 只能给已有投影
- 事件只带状态、摘要与最后输出，不搬完整转录；图片条目只回 `BlobRef`，模型拿不到像素
- 宿主重启丢拓扑与监听，会话本身还在适配器：父代理会失去对已建子会话的操作权，这是现有限制
- 读工具在 UI 线程执行，只能做投影查询与命令构造；补历史、worktree 与分支读取必须留给 worker
- 派遣卡片在受理后保持执行中，管线收尾才落结果；用户发消息打断时派遣卡片标未送达。`send` / `interrupt` / `respond` 的卡片只表示受理，之后的失败以 `effect_failed` 为准
- `respond` 打开后模型可代答审批与提问，两个开关默认关闭，打开前要清楚风险
- 事件风暴靠按收件人合并与 8 条 / 8 KiB 封顶兜住，被丢的条数会在正文里报出来
- `agent_catalog` 的 `repo` 是只读 git 查询，不限制路径；要收紧到工作区得另加策略

## 11. 测试

| 层 | 覆盖 |
| --- | --- |
| `tui-orch` | 范围与可见性、发送/回应/打断、派遣各阶段、监听次数与自动监听、观察与状态镜像、响应序列化 |
| `tui-rcip` | 事件信封识别、与时间上下文叠加、坏信封按普通文本 |
| `tui-shell` | `submit_orch_event` 的能力门与轮次清零、`Context` 落点、结果回灌不受影响 |
| `tui-ui` | `orch.event` 注入行黄金帧、轨迹屏来源 |
| `agent-tui` | 11 个工具的参数默认值与边界、错误码、结果 JSON 形状、brief 过滤、同步失败折叠、self-send、事件聚合与封顶、`view_ready`、User 不投递、阻塞窗口开合与结果/事件一次交付、用户打断后结果作废与事件放行 |
| mock / PTY | 派遣 → 子回合 → 父会话被结果与事件一次唤醒 → 再调用；mock 的 `orch` 脚本与 `orchestration_spawns_a_child_and_wakes_the_parent` |

```text
cargo test -p tui-orch -p tui-rcip -p tui-shell -p tui-ui
cargo test -p agent-tui
cargo test --workspace
cargo run -p xtask -- check
cargo run -p xtask -- schema --check
```
