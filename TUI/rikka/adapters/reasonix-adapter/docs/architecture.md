# reasonix-adapter 架构

Reasonix Studio host 是本机 loopback HTTP + SSE 服务，GUI 与适配器都只通过端口和 token 访问它。reasonix-adapter 位于 agent-tui 与 host 之间：对前端讲适配器协议 v2，对 host 讲 HTTP 与 SSE，把会话、回合、审批与状态翻译成协议事件。它没有自己的 agent 循环，也不持有会话内容，真源在 host，适配器只维护已附着会话的投影。用法见 [README](../README.md)，线协议见 [json-rpc-api](../../../docs/json-rpc-api/README.md)

> 控制面契约见 [host-control.md](host-control.md)。host 是 per-home 单实例，适配器走发现 → 控制口 → 短期 token；本文第 2、5、6 节的 Hooked/Handover/Takeover、`--no-gui-hook`、退出杀 host 仍是迁移前描述

## 1 边界

- 身份 `reasonix` 0.1.0，协议 2.0；`initialize` 只接受同 major，版本不符回 `-32010` 并退出 1
- 声明 34 项能力：`chat.stream/reasoning/tools`、`prompt.send/attachments/delivery`、`interaction.approvals/permission/questions/plan_review/suspend`、`models.list/switch/effort`、`providers.list/edit/probe`、`sessions.list/create/interrupt/interrupt_keep_queue/compact/replay/fork/rewind/park/switch_running`、`tasks.todos/subagents`、`status.fields/usage`、`events.timestamp`、`goal.state/control`
- 宿主没有 rename/delete、agent 目录、命令与文件补全、下行图片与 diff，这些一律不声明；上行附件走 `POST /attachments`，归 `prompt.attachments` 管；对应未声明的方法回 `-32011`，`data.error` 带会话
- 模型元数据随供应商 entry 保存，没有独立的模型表，因此不声明 `models.edit`，`model.save` 固定回 `-32011`
- 与 Studio GUI 默认共用同一份 home；`--host-home` 指定另一份数据并关闭 GUI 共存；`--no-gui-hook` 只用于测试或排障
- 不读写会话内容，只为列表取会话文件 mtime；不探测 host 安装位置，`--host-bin` 是唯一入口

## 2 进程与任务拓扑

```text
agent-tui
  │ stdio NDJSON 请求 / 通知
  ▼
reasonix-adapter
  ├─ stdin 线程：阻塞 read_line → 行通道
  ├─ stdio 事件循环：stdin / LinkSignal / 事件三源 select，单 writer
  ├─ supervisor：250 ms tick；GUI 进程 1 s 检查，Hooked 下每 tick 探活 host
  ├─ takeover：后台 spawn 自己的 host（握手最长 60 s）
  ├─ 每会话：SSE 订阅 + todo/status 刷新
  ├─ gap loop：序号缺口或缓冲溢出的会话重建
  └─ UI 请求过期定时器
       │ HTTP + SSE（loopback + token）
       ▼
reasonix-studio-host.exe（GUI 的，或适配器自己 spawn 的）
```

- 多线程 tokio；stdin 交给阻塞线程（`read_line` 不能进 `select!`，取消会带走已读字节），事件循环只等完整行
- 所有输出走一条 `BufWriter`，响应与事件顺序写出，`BrokenPipe` 视为正常结束
- 命令路径：stdio 请求 → `Adapter` 分派 → `Runtime` → `Client` HTTP；事件路径：host SSE → `map_live` 更新投影 → `EventSink` → stdout
- `shutdown` 顺序：停 supervisor 与 takeover → 关 Runtime（取消订阅、停 gap loop）→ 关 host（关 stdin 租约，5 s 不退则杀）

## 3 源码分层

| 位置 | 职责 | 约束 |
| --- | --- | --- |
| `main.rs` / `config.rs` / `transport/stdio.rs` | CLI、配置、行读取线程、三源 select、写回 | 只搬信封 |
| `blobs.rs` | 上行附件收块、sha256 与总长核对、按引用取回 | 只收图片，id 由前端分配 |
| `protocol/` | 协议 v2 副本：JSON-RPC、类型、事件、状态、UI 请求 | 不依赖 workspace crate，逐字段校验 |
| `host.rs` / `link.rs` / `process.rs` | host 进程与 GUI 发现：spawn、握手、租约、清理；Windows 进程、host 探活与 token 扫描；旧 host 有界等待/结束 | 不认识会话 |
| `adapter.rs` | 方法分派、initialize/limits、LinkMode 状态机、挂起事件 | 唯一写 `LinkMode` 的入口 |
| `reasonix/client.rs` / `runtime.rs` | HTTP、会话 id 绑定与解析、会话操作、订阅、attach/重建/rebind | 不折叠事件，attach/rebuild 串行 |
| `reasonix/manage.rs` | `/providers` 目录与协议、entry ↔ `ProviderSpec`、保存差异合并、probe 应答 | 只暴露契约字段，连接级原值不整条回写 |
| `reasonix/projection.rs` | `ProjectionState`、历史折叠、live 映射、序号与回放、待处理请求 | 每会话一把 `Mutex` |
| `reasonix/event_sink.rs` | 每会话暂停/背压/溢出、全局事件补发 | 不产生事件 |
| `reasonix/sse.rs` | SSE 解析、断线重连、缺口语义 | 只上报缺口，不重建 |
| `reasonix/wire.rs` / `error.rs` | 宿主 DTO；`Error` → `AdapterError` | camelCase 字段只到这里 |
| `bin/fake_studio_host.rs` | 测试夹具 host：fixture 路由 + SSE 脚本 + 请求日志 | 只在 dev 构建 |

`protocol` 与 `reasonix/wire` 是两套独立 DTO：前者是前端契约，后者是宿主私有字段；翻译集中在 `client` 与 `projection`，不让宿主字段渗进线协议

## 4 线协议面

- NDJSON，一行一条严格 JSON-RPC 2.0；`jsonrpc` 必须是 `2.0`，请求 id 必须非空字符串，`params` 缺省补 `{}`、显式 `null` 拒绝；响应只能有 `result` 或 `error`；客户端发 response 一律 `-32600`
- 错误码：`-32700` 解析、`-32600` 非法请求、`-32601` 未知方法、`-32602` 参数、`-32603` 内部、`-32000` 业务（`data.error` 为 `AdapterError`）、`-32010` 版本、`-32011` 未声明能力
- `initialize` 先连 host 再应答：Studio 在运行就 hook，否则 spawn；版本不符置 `shutdown` 并退出 1；重复 initialize 拒绝。`limits` 取两端较小值，适配器自报每会话 64 个在途事件、16 MiB blob
- 支持的方法：`session.list/create/attach/interrupt/compact/rewind/fork`、`prompt`、`models.list`、`model.set`、`effort.set`、`permission.set`、`goal.set/pause/resume/clear`、`manage.support`、`providers.list`、`provider.save/remove/probe`、`ui.response/dismiss`、`flow.pause/resume`，加 `initialize`/`shutdown`
- 正常会话方法都要 Runtime；没有就回“not initialized”业务错误；未声明能力的方法只要 initialize 过就回 `-32011`。`session.attach` 是唯一拉历史的入口，`session.list` 每次全量合并

**请求映射**：steer 运行中走 inbox（intent `steer`），空闲走 `/submit`；followup 走 inbox；interrupt 先 `/cancel` 再 `/submit`，compact 的 interrupt 投递只先 cancel。`prompt` 带附件时先 `POST /attachments {mime, data}` 换宿主 `@` 引用，把引用拼到正文尾部再提交；回显时按已知 `@ref` 摘回原话与引用，宿主历史里的 `@路径` 因此不会冒充用户输入。`blob.put` 按 256 KiB 收块，末块核对总长与 sha256；`blob.get` 只服务已收齐的上行附件。`model.set`/`effort.set` 写完刷快照发 `session_updated`，`default` 映射宿主 `auto`；`models.list` 取 `/models?answers=all` 并补回 `default` 档。`permission.set` 走 `POST /rt/<id>/tool-approval-mode {mode}`（204），模式只认宿主五档 `readOnly/dontAsk/ask/auto/yolo`（按宿主权限从低到高），写完同样刷快照；`SessionMeta.permission` 由 `/status.toolApprovalMode` 映射，档位表固定按保守到放行排列。`session.rewind` 先取 `/checkpoints` 把 `msgIndex` 换成宿主 `turn`，再 `rewind/prepare`（`scope: conversation`）与 `rewind/commit`；plan 的 `canConversation` 为 false 时带 `disabledReason` 拒绝。`session.fork` 同样用 `/checkpoints` 取落在 `msgIndex` 上的最小 `turn`，再 `POST /rt/<id>/branch/at`，把 `turn` 与默认分支名交给宿主，返回新路径的 `SessionMeta`，不修改源会话。`goal.set` 剥成对引号后 `POST /rt/<id>/goal`（空串即清空，非空时宿主先关 plan 模式），`goal.pause`/`goal.resume` 走同名子路径；`goal.clear` 复用 `/goal` 的空串。这三个端点只改目标状态、不提交回合，首轮要等下一句用户输入才续跑。pause/resume 的 `changed=false` 按业务错误拒绝，`goal.set.token_budget` 直接拒绝（预算是宿主启动配置）

**供应商管理**：`manage.support` 取 `GET /providers/protocols` 生成协议选项，字段位全开；`providers.list` 把 entry 逐条映射成 `ProviderSpec`：id 是 entry 的 `name`，label 取 `displayName`，模型显示名取 `modelAliases`（没有就回落 id），`visionModels` 决定 input 是否含 `image`，窗口与推理档分别取 `modelLimits`/`inheritedLimits` 与 `modelEfforts`/`inheritedEfforts` 的生效值，`hasKey` 只读。`provider.save` 先取宿主当前 entry 作基底，用“上次可见值 → 本次草稿”的差异重建 `modelAliases`/`modelLimits`/`modelEfforts`/`vision`，只把改过的连接字段（kind/baseUrl/apiKey）发回，连接级窗口、价格、预设与未改的继承值保持宿主原值；新建走 `POST /providers`，随后补一次 edit 落逐模型声明；显示名走 `/providers/display-name`，空串表示清除。`provider.remove` 调 `/providers/remove`（宿主对已不存在的 entry 也回 204）；`provider.probe` 只发 baseUrl/apiKey，候选模型、视觉与推理档由应答回填，协议不唯一时写 warning。写路由由宿主的 `providerEdit` 授权控制，关闭时回 403 `provider.editing_disabled`，适配器按 auth 业务错误透出；适配器拿不到 grant 查询接口，按 Studio host 默认开启静态声明写能力，host 关闭授权时 `manage.support` 不收缩（§11）。

## 5 host 所有权

**启动**：Studio 在运行且默认 home、未关 hook 时 hook 它，否则 spawn 自己的 host；Studio 已在运行但 5 s 内 hook 不到直接报错，不偷偷再 spawn 一个。显式 `--host-home` 是另一份数据，既不 hook 也不让位

**hook（仅 Windows）**

1. 进程表把 `reasonix-studio-host.exe` 归到父进程；父进程是本适配器或任意 `reasonix-adapter.exe` 的跳过，避免实例互认 GUI；`GetExtendedTcpTable` 取 host 的 IPv4 LISTEN 端口
2. 扫 shell 内存，取恰好 64 个 hex 的候选：8 MiB 块读取、失败退 4 KiB 页，跨块留 63 字节，单进程上限 512
3. `GET /runtimes` 逐组探活，必须带 `Host`、`Origin`、`Cookie: reasonix_token=<token>`，2 s 超时，返回 JSON 数组才命中
4. `gui_present` 另有 GUI 进程名判断，只覆盖 shell 尚未 spawn host 的让位窗口；`host_present` 只认 host 父子关系，不受 Electron GPU/renderer 等同名 helper 影响；hook 按父子关系定位，不依赖 shell 名，Electron 与 Tauri 都适用

**状态机**（`LinkMode` 共享：supervisor 轮询推进，适配器按连接结果修正）

| 模式 | 含义 | 转入 | 转出 |
| --- | --- | --- | --- |
| Owned | host 自己 spawn | 启动时无 GUI 或禁用 hook | 发现 GUI host → Handover |
| Hooked | 连 GUI 的 host | 启动 hook、让位成功 | host listener 关闭 → Takeover |
| Handover | 自己的 host 已停，等 hook | Owned 发现 GUI host、hook 失败 | hook 成功 → Hooked；GUI host 消失 → Takeover |
| Takeover | 等自己的 host 重启 | Hooked 发现 host 关闭 | rebind 成功 → Owned；GUI host 又出现 → Handover |

supervisor 250 ms 一 tick；GUI 进程名 1 s 检查一次。Hooked 下每 tick 用 500 ms 超时 TCP 连接 host listener，连续 2 次失败就发 `HostLost`——host 的 listener 在 `Shutdown` 一开始就关，比 Electron helper 退完早得多，也不往 host 请求日志里写探活记录。Handover 每 2 s 重试 hook，30 s 仍失败只报一次错并继续等；Takeover 每 tick 触发一次轮询，启动失败才冷却 3 s，单实例只留一个 takeover 任务，GUI 回来就 abort

**让位与接管**：让位先停自己的 SSE/订阅再关自己的 host，发全局 `suspend`；接管在 host listener 关闭的同一 tick 停旧订阅、后台 spawn 新 host，`Runtime::rebind` 成功发 `resume`。旧 host 的 stdin 租约之外还有 SSE：`http.Server.Shutdown` 会等所有在途连接，适配器的 SSE 不断开就会等满 10 s；所以 `detach_host` 在启动新 host 之前先取消订阅。切换只用一个 suspend id，文案变化不换 id、同句不重发；过程中发 `host.handover` / `host.attached` / `host.takeover`

**rebind**：新 endpoint 先用 `/runtimes` 验证，失败旧连接不动；打开会话前先等旧 host 退出或到点强制结束（2 s 等待 + 1 s 收尾），避免新 host 只拿到 read-only lease。旧 runtime 按记录的持久路径（无路径的新会话按工作区根）在新 host 重新打开，组内壳 id 一起改绑，迁移失败的只记日志；随后重建提前停掉的那批订阅，投影、序号与分页保留，壳看不到 runtime id 变化

**host 契约**：`--host-bin` 以 piped stdio 启动（Windows 加 `CREATE_NO_WINDOW`），第一行 stdout 必须是 `{"version":1,"origin":"http://127.0.0.1:<port>","token":"…"}`，4096 字节、60 s 超时；origin 只接受 loopback http，token 至少 32 字符。stdin 是父进程租约，关闭后 host 才退出；握手后的 stdout 只有 act 行，适配器读走丢弃；stderr 留 2 KiB 尾巴

## 6 会话身份

壳的 session id 有两种形状：活 runtime 的 `r<序号>`（host 进程内编号，不能跨进程）与持久会话的绝对路径（`/tree` 的 `path`，跨 host 与 GUI 稳定）

`Client` 用 `bindings` 把壳 id 绑到 `{runtime_id, path, root}`。解析顺序：已绑定命中当前 host；非路径原样当 runtime id；路径 id 先按路径 `POST /runtimes` 打开（宿主对已在跑的会话返回原 runtime），再走 `/rt` 通道。`session_roots` 从 `/tree` 与绑定补齐工作区根

`session.list` 合并 `/tree` 与 `/runtimes`：树中会话已有活 runtime 时以活状态为准，壳已用路径 id 的继续用路径 id；没有 runtime 的以路径为 id、状态 `idle`；树上没有的活 runtime（尚未落盘的新对话）单独追加；`archived` 与空路径跳过

`map_session`：标题 `label` 为空回退 `runtime.name`；`running` 决定 `working`，无状态标 `error`；`cwd` 优先 `workspaceRoot`，其次 runtime root，最后 `status.cwd`——后者是会话存储目录，不是工作区；`effort` 丢掉空值、`default` 与 `auto`；更新时间取会话文件 mtime

`session.create` 用 `cwd`（缺省进程 cwd）与 model/agent 建 runtime，runtime id 直接作为壳 id；`effort` 建好后单独设置，404 让 create 失败，其它错误只降级

## 7 投影

每会话一份 `ProjectionState`（`Mutex` 保护），保存回合游标、文本/推理/工具前缀、回放日志（上限 50 000 条）、`folded`、待处理请求、压缩、todos/subagents/状态字段与最近 `SessionMeta`

**附着**：attach 与 rebuild 共用 `lifecycle` 锁。首次附着取 `/events/replay` 的 watermark、全量历史（200 条/页、最多 50 页，按 `msgIndex` 排序去重）、todos、subagents 与状态快照，折成回放事件后按 cursor 分页；目标快照随状态一起进回放。已折叠时直接从内存日志分页。页大小默认 200、上限 500；cursor 必须是十进制 u64，limit 为 0 或非法 cursor 拒绝

**回退**：`session.rewind` 也在 `lifecycle` 锁内。先查投影已折叠且空闲、宿主 `/status` 未运行、`at` 是 `turn:<msgIndex>`、`/checkpoints` 里有同 `msgIndex` 的回合；prepare/commit 成功后删掉边界及之后的回放事件，清回合游标、文本/推理/工具前缀与 `seen_turns`/`closed_turns` 里的同批条目，再重放 todos/subagents/状态快照，强制发 `session_updated(idle)` 与 `session_rewound`。序号不复位，新事件继续用更大的 seq；`msgIndex` 会被下一轮复用，`seen_turns` 必须一起清。commit 报错但可能已落盘时触发重建，把投影拉回宿主真源

**分叉**：`session.fork` 与回退共用 `lifecycle` 锁，但不要求空闲、不校验 `is_folded`：运行中的会话仍可分叉更早的已完成回合，正在跑的回合由宿主拒绝。`at` 仍是 `turn:<msgIndex>`，用 `/checkpoints` 里同 `msgIndex` 的最小 `turn` 换宿主回合号；`POST /rt/<id>/branch/at` 只回新会话路径，随后合成 `SessionMeta`（标题 `<原标题> · fork`，cwd 继承源，状态 `idle`），把路径与源工作区根记进 `session_roots`，源会话已知的 `@ref` → 引用也一并留给分支，壳按路径 attach 折叠历史时还原回显。分叉只复制对话，不复制工作区文件，也不改源投影、不发事件

**历史折叠**：非 steer 的 user 消息关闭上一回合，开 `turn:<msgIndex>`，发 `turn_started` 与 `user_message`；带附件的提交按已知 `@ref` 摘回原话与引用，`@路径` 不进入用户消息；`hostAuthored` 的 user 消息是宿主自己写的目标续跑，整条跳过，不占用户消息竖条；assistant 的 reasoning/text/toolCalls 折成思考、文本、工具调用，tool 消息折成结果，`workDurationMs` 留在回合里；会话不在 working 时才收尾最后一个回合

**live 映射**：`turn_started` 先关旧回合；`steer`/`reasoning`/`text`/`message` 走增量；`tool_dispatch`/`tool_result` 按 call id 配对；`usage` 只记不单独发（回放快照另发 `status_usage` 声明 `accumulate` 口径），`turn_done` 收尾；`approval_request`/`ask_request` 变 UI 请求；`compaction_*` 按稳定 id 更新；`graph_delta` 维护子代理；`phase` 写状态字段；`notice` 过滤 operator，`decision_receipt` 结算待处理请求

**去重**：历史先把完整文本写进 `text_prefix` / `reasoning_prefix` / `tool_prefixes`；live 可能重放整段再续增量，`consume_prefix` 吃掉重合部分。工具结果与历史相同就不重发，否则按 call id 覆盖

**序号**：会话事件从 1 单调递增，`content_delta` 内外层 `seq` 一致；回放日志超 50 000 条丢最早。全局事件（suspend/resume/无会话 notice/error）没有 `seq`

**请求**：审批变 `Approval`（`kind: plan` 变 `PlanReview`），选项按宿主允许位增删 `deny`/`allow`/`session`/`persist`；问卷单题非多选变 `Question`，多题或多选变 `Form`（`Select` 字段）；`skipInMs` 转 `expires_at_ms` 并挂超时定时器，到点发 `request_cancelled(timeout)`

**应答**：审批值映射成宿主 `approve` 的 `allow/session/persist` 三元组；问卷回 `Selected`；表单每字段变 `{QuestionID, Selected, Value?}` 的 PascalCase 答案。放弃：审批按拒绝并回 `request_resolved`，问卷/表单回空答案并 `request_cancelled(dismissed)`，404 视为已消失

**状态**：有待处理 `waiting`，有当前回合 `working`，否则 `idle`；只在变化时发 `session_updated`。`/status` 快照保留 live `phase`，状态行只报 context、cache、preset、goal；权限档位走 `SessionMeta.permission`，不占状态字段。`goal`/`goalStatus`/`goalRuntime` 翻成目标快照：`running`→`active`、`complete`→`complete`（正文已清空时沿用上一份目标）、`blocked`+`stopCause=manual` 与 `stopped`→`paused`、其余 `blocked`→`blocked`；`reason` 由停因决定（预算、等用户只报停因，评估器失败与停滞拼上 `lastReason`，无停因的报告取 `lastReason`）。进度取 `tokensUsed` 与 `workDurationMs`，上限恒缺省，只在快照变化时发 `goal`

## 8 事件管道与重建

**EventSink**：容量 256 的 mpsc；每会话记暂停/阻塞/溢出/队列。未暂停且通道有空位就直发，否则入队；超过 4 MiB 清队列、置溢出并触发重建，同时发全局错误。`flow.pause` 只停投递，不停 SSE、不改投影；`resume` 按原序补发。重建成功清缓冲但保留手动暂停，取数失败只清溢出标记

**SSE**：解析 `id`/`data` 多行/注释，空行成帧，`kind` 必填。45 s 无数据判死；断线按 250 ms → 2 s 退避重连，带 `Last-Event-ID`。收到 `stream_gap` 或序号不连续即判缺口，交给 gap loop 重建

**重建**：先取消旧订阅；快照、watermark、历史、todos、subagents 最多取 3 次，失败不动旧投影，清溢出标记后只重挂 SSE。成功后先折一遍算条数，取 `base = max(旧 next_seq, 历史条数 + 待处理 + 3)`，历史事件排在 `base` 前，`finish_rebuild` 后 live 序号接旧值；待处理请求、todos/subagents/状态重放。最后发 `seq 0` 的 `notice(stream_rebuilt)`（不进回放），壳清投影后重新 attach

**刷新**：`todo_progress` 触发 `/todos`，`turn_done`/`compaction_done` 触发 `/status`；通道容量 1，刷新期间的新信号合并；状态快照替换易变字段并保留 `phase`

## 9 错误映射

`Error` → `AdapterError`：HTTP 传输失败与 SSE 断流映射 `internal` 可重试；401/403 → `auth` 不可重试；429 → `rate_limit` 可重试；409 与其余 4xx → `protocol`（409 可重试）；5xx → `internal` 可重试；JSON、cursor 与参数校验 → `protocol` 不可重试。回退的 `checkpoints`/`prepare`/`commit` 例外：非 2xx 的纯文本、plan 的 `disabledReason` 与 commit 应答体的 `error` 都转 `Refused` 业务错误原样透出，只有 HTTP 拒绝带状态，401/403/429 仍按原映射；commit 的 5xx 与传输中断视为可能已应用，触发重建。分叉的 `branch/at` 拒绝是 `Reason` JSON，取 `error` 原文转 `Refused` 业务错误，401/403/429 仍按原映射

业务错误统一 `-32000`，`data.error` 是完整 `AdapterError`；未声明能力 `-32011`；参数反序列化失败 `-32602`；上游 `Error::Status` 带 `code` 时消息保留该码

## 10 测试

- 单元测试随模块：握手、SSE 重连、投影折叠/去重、审批/问卷/压缩/子代理、重建序号、EventSink 背压、hook、错误映射、limits
- `fake-studio-host`：fixture 路由（含按序应答 `sequence`）、alias、SSE 脚本、请求体子集断言与纯文本错误；请求校验 `Host`/`Origin`/`Cookie`；stdin EOF 退出；`FAKE_HOST_LOG` 记请求
- 进程级：`stdio.rs` 覆盖握手/退出、列表/新建、附着/发送/打断/实时事件、模型/effort/压缩、`-32011`、非法 cursor、放弃审批、版本与解析错误；`attachments.rs` 覆盖 blob.put 分块与校验、附件经 `/attachments` 拼 `@ref`、回显与缺失引用拒绝；`rewind.rs` 覆盖回退成功/运行中/无检查点/宿主禁用/宿主拒绝；`fork.rs` 覆盖分叉成功/运行中早回合/运行中回合/无检查点/宿主不可分叉；`goal.rs` 覆盖 attach 的目标阶段与预算进度、四个目标方法打到宿主路由、宿主未改目标与预算参数的业务错误；`providers.rs` 覆盖 support 与列表映射、新建请求体与密钥不回显、新建后补 edit、成功编辑与改名回填、删除、probe 候选与协议 warning、403 写禁用、`model.save` 未声明；`session_list.rs` 树合并与路径附着；`resilience.rs` 缺口重建与 flow 暂停；`rebind.rs` 换 host；`host.rs` 启动失败
- `cargo test`、`cargo clippy --all-targets -- -D warnings`

## 11 已知边界

- hook 仅 Windows；其它平台 `gui_present` 恒 false，始终 spawn 自己的 host
- 两个 GUI 同时运行不支持；默认 home 下，GUI 启动到让位之间约 1 s 两个 host 共用数据
- 回放 50 000 条、历史 10 000 条消息、事件缓冲 4 MiB、attach 单页上限 500
- SSE 静默 45 s 判死；重连上限 2 s；host 握手 60 s；启动 hook 5 s；Handover 报错阈值 30 s
- 会话事件有序号、全局事件无；`stream_rebuilt` 的 `seq 0` 是唯一例外；事件里不会出现 `Image`/`Diff`/`FileContent`
- 回退只删对话，不提供代码回滚与撤销；GUI 自己发起的回退不经过适配器（`rewind_changed` 被丢弃），跨客户端回退后可能需重建才收敛
- 分叉只复制对话，不复制工作区文件，分支共享源工作区；标题固定为 `<原标题> · fork`，不跟随源标题变化
- 回退要求 host 提供 `/checkpoints` 与 `/rewind/*`；分叉要求 `/rt/<id>/branch/at`，旧宿主缺接口均按业务错误暴露，能力声明不按宿主版本收缩
- 运行中分叉更早的已完成回合由 host 的边界判断放行；正在跑的回合、无检查点或未持久化的会话由 host 拒绝
- GUI 自己发起的分叉不实时通知适配器，分支文件通过 `session.list` 与 `/tree` 后续出现
- 目标预算只取宿主启动配置 `agent.goal_budget`，`goal.set` 不接受 `token_budget`；`complete` 时宿主会清空 `goal` 正文，快照沿用上一份目标，进程重启后无从恢复
- 宿主的 `POST /goal` 与 `/goal/resume` 只改状态、不起回合：设好或恢复的目标在下一句用户输入后才由 turn loop 续跑，适配器不替它提交 prompt（桌面端立刻开跑走的是 `/goal` slash 提交，会留下宿主写的首轮用户消息）
- 历史里 `hostAuthored` 的 user 消息（目标续跑）不进回放，回放条数因此可能少于宿主历史
- 上行附件字节与 `@ref` → 引用只活在适配器进程里：进程重启后认不出旧 `@ref`，历史正文里的 `@路径` 会原样露出，缩略图退化为占位；prompt 里照旧有 `@路径`，模型侧不受影响。分叉时源会话的对应关系会带进分支，重启后的旧分支同样受此限制
- 供应商没有独立模型表：模型随 entry 保存，`models.edit` 不声明，`model.save` 回 `-32011`；新建 provider 的逐模型别名/窗口/推理档由创建后的第二次 edit 补，第二次失败时 entry 已存在但这些声明未落
- 一个显示名可以对应多条 entry；v1 按 entry 逐条暴露，`provider.save` 的显示名只改当前 entry 的 `name`，不做分组聚合
- 供应商写能力按 Studio host 默认开启静态声明；适配器无法查询 `providerEdit` grant，连到关闭授权的 host 时保存/删除回 403，`manage.support` 仍声明可写
- 已保存供应商的 probe 没有新密钥可用：适配器不读宿主密钥存储，未输入新 key 时以空 key 探测，宿主可能回 401；这是已知限制
- 连接级 `contextWindow`/`maxOutputTokens`、价格、预设与 `modelShorts` 不在契约字段里，管理面不显示也不回写；清空模型别名不会改变聊天选择器里由宿主短名生成的显示名
- 宿主的负 `maxOutputTokens` 是“不设上限”的存储写法，契约的 `Option<u64>` 没有对应表达：读取按空值，保存会回到继承（0）
