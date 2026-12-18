# Agent TUI 架构设计

## 1. 设计原则

1. **前端不认识 agent**：源码中不存在产品名分支，只有能力与通用动作
2. **能力即接口**：能力集决定 UI 是否存在；能力变更触发整体重算
3. **真源在适配器**：前端只持有投影缓存，不写 transcript
4. **单一终端所有者**：raw mode、alt-screen、鼠标、光标、flush 只在一个模块出现
5. **单一绘制出口**：`ratatui` 只出现在 `render` 与 `terminal`，其他 crate 不接触框架类型
6. **整帧合成 + 终端 diff**：任何输入、事件或后台结果处理完都按最新状态整帧合成，画面上有没有变化由终端按格 diff 抑制
7. **协议严格、界面乐观**：输入立即反馈，协议消息逐字段校验

## 2. 进程与线程拓扑

```text
agent-tui（父进程，单适配器）
├─ 主线程：UI 循环（状态、合成、布局、绘制、flush）
├─ stdin 线程：crossterm 事件 → 有界通道
├─ adapter 读线程：子进程 stdout NDJSON → 事件通道 + 应答通道
├─ adapter 写线程：命令与流控 → 子进程 stdin
├─ adapter 监督线程：退出状态与强制终止
├─ stderr 线程：有界诊断缓冲
├─ media worker ×1（按组合并）：数学、Mermaid、图片解析
├─ image encode worker ×2（按 placement 合并）：Sixel 载荷
├─ fs worker ×1（按根合并）：git 状态快照，超时杀子进程
├─ branch worker ×1：分支目录、checkout 与 worktree，串行，超时杀子进程
└─ tick：动画与超时
        │
        └─ 适配器子进程（stdio JSON-RPC）
```

UI 不用 tokio：终端归主线程，stdio 加线程已够；各类 worker 由 `tui-work` 的 `Pool` 起停，每域一池

## 3. Workspace 与依赖

| crate | 职责 | 允许的内部依赖 |
| --- | --- | --- |
| `model` | ID、事件、内容块、能力、错误、命令 | 无 |
| `protocol` | JSON-RPC 信封、NDJSON、版本协商、schema、wire 映射 | `model` |
| `rcip` | 带内能力调用：信封、增量解析、工具表、提示词 | 无 |
| `adapter` | 子进程启动、握手、监管、路由、流控、stderr | `model`、`protocol` |
| `shell` | AppState、会话表、投影、动作、能力有效集、注意力 | `model`、`rcip`、`input` |
| `orch` | 编排核心：策略、拓扑、监听、派遣状态机、上下文视图（只读端口） | `model` |
| `fs` | 目录读取、路径换算、根入口、git 快照与分支/worktree 操作 | 无 |
| `core` | 格几何、样式、画布、文本测量、命中区、图片载荷 | 无 |
| `token` | 纯启发式文本 token 估算：内容识别、通用/专项规则、定点系数 | 无 |
| `cache` | 缓存契约：释放边界、按用途预算、带权重的并发淘汰与记账 | 无 |
| `render` | RenderTree、布局、虚拟化、widget 绘制分派 | `core` |
| `rikka-tui` | 组件层：主题、按钮、输入位、编辑器、正文行、i18n、markdown | `core`、`input`、`render` |
| `media` | 数学（RaTeX）、Mermaid、图片解析/资产/编码；产出 `Artwork` | `cache`、`core`、`model` |
| `input` | 输入归一化、键位表、鼠标状态机、选区、命中解析 | `core`（`render` 仅测试） |
| `terminal` | crossterm 后端、帧循环、光标、剪贴板、OSC | `core`、`input`、`work`（`render` 仅测试） |
| `ui` | 屏（`screens/`）、卡片（`cards/`）、浮层（`popups/`）、窗口与分派 | `rikka-tui`、`shell`、`render`、`input`、`model`、`media`、`fs`、`cache` |
| `work` | 键控作业与线程组：合并、取消、有界 worker | 无 |
| `app` | 二进制入口、CLI、配置、装配、日志 | 全部 |
| `adapter-sdk` | 可选：Rust 适配器 SDK | `model`、`protocol` |
| `mock-adapter` | 能力矩阵与一致性测试用适配器 | `model`、`protocol`、`rcip` |

`xtask check` 校验本表（dev-dependencies 除外）；新增 crate 需同时登记本表与 `ALLOWED_DEPENDENCIES`

### 3.1 分层纪律

| 层 | crate | 禁止 |
| --- | --- | --- |
| L1 基座 | `core`、`token`、`render`、`input`、`terminal`、`work` | 出现会话、回合、工具等任何领域词；依赖产品侧 crate |
| L2 组件 | `rikka-tui`、`cache` | 依赖 `shell`、`model`、`media`、`fs` |
| L3 拼装 | `ui` | 实现 `CustomPaint`；直接出现 `crossterm` / `tui_terminal`；正文虚拟行流以外使用 `Painter` |

依赖只能向下：L1→L1，L2→L1+L2，L3→全部。三层检查全启用，验收命令 `cargo run -p xtask -- check`。agent 名扫描豁免 `model`（供应商展示名表是数据，不是分支）

`shell` 与 `adapter` 不互相依赖：`app` 注入命令、事件与类型化应答三条通道；信封与应答类型归 `model`，`protocol` 只做 wire 映射

### 3.2 app 内部

`crates/app/src` 按职责分目录，依赖无环：`command → app → host → orch`，`io` 与 `config` 是叶子，`orch` 只引用自己

| 目录 | 职责 |
| --- | --- |
| `app/` | UI 循环、动作分派、命令与事件搬运 |
| `orch/` | 编排宿主、阻塞窗口、编排工具与通知、worktree 与分支目录 worker |
| `io/` | 后台 worker 与外部进程：媒体、附件、git、剪贴板、编辑器、打开落点 |
| `config/` | 配置读取与写回、设置映射、注入清单 |
| `host/` | 时钟、系统信息、通知、stderr 兜底、RCIP 工具表 |
| `command/` | `--demo` 与 `--smoke` 子命令 |

阻塞窗口是编排宿主的内部状态，跟着 `OrchHost` 放在 `orch/blocking.rs`；`app` 侧只经 `OrchHost::blocking_*` 读写，不反向持有

## 4. 数据流

```text
adapter stdout → protocol 解码 → model 事件
  → shell 投影（按 session 路由）→ ui 组合（屏 + 浮层）
  → render 布局/绘制 → Canvas → ratatui diff → crossterm
  → 图片带外层 → 光标 → flush

输入 → 归一化 → 命中图/浮层路由 → Action
  → shell 状态变更 或 AdapterCommand
```

## 5. 协议层

- **帧格式**：NDJSON，一行一条严格 JSON-RPC 2.0；坏 JSON、非法信封、未知方法或事件 kind 都按适配器违约终止
- **信封**：请求带非空 `id`，通知不带；响应只有 `result` 或 `error`；不支持批量；解析错误的响应 `id` 为 null
- **握手**：`initialize` 报版本、客户端限制，适配器在应答里回身份、能力整份快照与自身限制；同 major 兼容，否则 `-32010` 退出；`initialized` 事件是可选的能力快照广播
- **能力**：扁平 id 数组，未知 id 忽略；`capabilities_changed` 只发整份快照。硬依赖：`prompt.delivery` 要 `prompt.send`，`models.switch`/`models.effort` 要 `models.list`，`models.edit` 要 `models.list`，`providers.edit`/`providers.probe` 要 `providers.list`，`sessions.switch_running`/`sessions.fork` 要 `sessions.park`，`sessions.rewind` 要 `sessions.replay`，`sessions.interrupt_keep_queue` 要 `sessions.interrupt`，`agents.switch` 要 `agents.list`，`commands.list` 要 `commands.invoke`，`skills.invoke` 要 `chat.stream`、`prompt.send`，`skills.list` 要 `skills.invoke`，`skills.manage`/`skills.mount` 要 `skills.list`，`mcp.manage` 要 `mcp.list`，`mcp.session` 要 `sessions.create`，`status.cost` 要 `status.fields`，`goal.control` 要 `goal.state`，`goal.budget` 要 `goal.control`；`sessions.park` 软依赖 `sessions.replay`；不满足进诊断
- **多路复用**：会话级请求/通知在 `params` 带 `session`；事件带单调 `seq`（从 1 起），前端按会话去重。`skills.list` 例外：`session` 可省，没有会话的屏（落地页）按 `cwd` 取目录级技能目录。方法集与事件集见 [json-rpc-api](./json-rpc-api/README.md)
- **生命周期**：`session.interrupt` 结束当前回合、撤掉待处理请求、状态回 `idle`，会话保留；排队 `follow_up` 缺省清空，`keep_queue` 为真时保留（要 `sessions.interrupt_keep_queue`）；未声明则无打断入口。`session.rename`/`delete` 应答 `null`，以 `session_updated`/`session_removed` 为准；`session.list` 全量返回，未出现的会话丢弃
- **分叉与回退**：`session.fork { session, at }` 以回合为界并含该回合，新会话历史停在 `at`，应答 `SessionMeta`，历史由适配器写进回放；`session.rewind { session, at }` 删 `at` 及之后的回合，应答 `null`，适配器先改历史与回放再发 `session_rewound`，前端据事件截断。`session.fork` 的 `at` 须存在；`session.rewind` 还要求该回合带用户消息、会话空闲且投影完整；同会话操作在途都拒绝；只动对话不动文件；给不出边界的适配器不得声明对应能力
- **OpenCode 回退**：`revert.stage`（`files: false`，不还原文件）标边界，`revert.commit` 删边界及之后消息；失败 `revert.clear` 撤销，已有 stage 拒绝。提交后先裁 replay 发 `session_rewound`，再重排 seq 广播 `stream_rebuilt`（只发在线前端、不进回放），在线前端按新回放重附着并重发会话元数据与待办/子代理快照，避免新前端复活已删回合
- **Form 与结算**：`ui.request` 用扁平 `UiField`；`ui.response` 的 `value` 按字段 kind 定型（文本、布尔、选项 id，`default` 同理），前端校验 `required` 与类型；其余请求透传：选项发 id，带反馈发 `{ option, feedback }`。用户放弃走 `ui.dismiss`（不带值），由适配器按自己的协议拒绝或取消，前端不参与字段校验。请求带可选 `expires_at_ms`，`request_resolved` 为已应答、`request_cancelled` 为超时/被取代/会话结束/用户放弃，回放按同一生命周期重建
- **压缩与用户消息**：`session.compact` 只表达请求（应答 `null`），进度走 `compaction` 事件；`user_message` 在适配器接受 prompt 时发出，`steer` 立即记录，`follow_up` 在该回合开始时记录，回放不依赖前端侧记录
- **重放**：`attach` 按 cursor/limit 返事件页，`next_cursor` 空即读完；实时与回放共用事件与去重逻辑，须还原全部可见内容块，大对象字节走 `blob.get`
- **流控**：两侧握手各报每会话最大在途，取小值；到顶发 `flow.pause`，回执降到一半发 `flow.resume`；只停该会话增量
- **大对象**：事件只传 `BlobRef { id, mime, size, sha256, name? }`；字节走 `blob.get` 的 256 KiB 分块 base64，前端校验块连续性，app 校验大小与 sha256。适配器发引用前须读过字节，会话存活期内须能读回（来源失效退回文件引用）
- **生命周期控制**：`suspend` / `resume` / `exit_request` 是全局事件，不进回放；`suspend` 让前端进入全屏挂起并锁输入，`resume` 按 `id` 解除挂起或撤回退出确认；`exit_request` 确认后走正常退出。能力 `interaction.suspend` / `interaction.exit` 未声明时事件丢弃并记协议错误
- **内容归属**：`image`、`diff`、`file_content` 带可选 `call_id` 挂到 `ToolCall`，对不上才落独立条目。`diff` 每调用 ≤16 文件、单文件 256 KiB、单调用 1 MiB，超限截 patch 留统计；`file_content` 单份 256 KiB 截断，`write` 是最终内容、`read` 去掉行号前缀
- **关键字段与安全**：`tool_call` 可带 `key_field`，参数是 JSON 对象时展示该字段值（字符串转义后加双引号），缺省或解析失败回退原文。错误码：业务 `-32000`（`data.error` 为 `AdapterError`）、未声明能力 `-32011`、版本不兼容 `-32010`；适配器输出按不可信文本处理，拒绝 ANSI、布局、HTML，链接需手势

## 6. Shell 状态

`AppState` 只持适配器信息、累计声明与能力解析结果（有效集、节点状态与诊断）、会话表、当前附着、注意力队列、注入清单与 agent 侧投影，以及最近的错误、提示、命令输出与挂起/退出请求；`SessionEntry` 每会话持 `meta`、`retention`（`Full`/`Summary`）、`projection`、`last_seq`、`unread`、`pending_requests`、`last_viewed`，外加不进 transcript 的整表快照（`todos`、`subagents`、`status_fields`、`goal`）与 `commands`/`completions` 缓存；`queued` 记宿主已发、还没开回合的 `follow_up`，`last_outcome` 记最近一次回合结局

表现状态按用途分组装进 `UiState`（`windows`、`views`、`prefs`、`interaction`、`lifecycle`、`notifications`、`media`、`clock`、`outbox`），crate 内可见；会话真相只在 `Shell`，UI 不反向写

- **投影**：`SessionProjection` 按回合存用户消息、文本、思考、工具调用/结果、diff、文件正文、图片与文件引用、通知、压缩与请求；实时与回放共用同一条折叠路径，按 `seq` 去重。系统提示词单存 `SystemRecord`（64 KiB 封顶）；逐条上下文注入是普通 `Context` 条目，协议说明与目标续跑在对话屏留一行入口，工具结果回灌不进正文、只在工具卡片里看，原文都在轨迹屏展开。思考按 `segment` 归并，耗时只认 `elapsed_ms`；压缩按 `id` 原地更新，空闲压缩落进会话级合成回合
- **落款**：一条消息 = 一个用户回合 + 其后连续的 RCIP 回灌续回合，只在组末画一次复制、分叉、回退、`↑入 ↓出` 用量与结束时刻，段间 `·` 分隔；复制取整组助手文本，用量组内求和，时刻取组末回合。分叉仅在 `sessions.fork` 存在且组内有用户消息时出现，回退还要会话空闲。宿主结果已作为回灌提示词送出、下一回合还没定性时先不画落款，避免回合之间闪现
- **附着与保留**：附着即本地切换 `attached`；`Full` 且无缺口不发 RPC，`Summary`、无投影或缺口才分页 `session.attach`，期间实时事件按 seq 缓冲、回放后合并。附着会话恒 `Full`，轨迹列与轨迹子屏看着的会话也升 `Full` 并按需补历史（只记账不附着）。历史页只喂投影，不产生未读、提醒或注意力；每条页记住自己的命令 id，新一轮 attach 接管后旧页整页丢弃。离开只读视图后在途的页不再续取，投影标不完整，下次查看从零重放；最近访问的 5 个 `Full`，其余 `Summary`；无 `sessions.replay` 时全部 `Full`。投影回放到位之前 `loading` 为真，界面据此区分「载入中」与「没有内容」。单会话投影上限 10k 条目或 8 MiB
- **工作区与目录**：落地页新建默认用程序 cwd，cwd 按钮改选的目录只作用于下一次 `session.create`，底角按「目录名:仓库分支」显示（目录不在仓库里只显示目录名）；分支名单独成按钮：浮层列出本地/远程分支与该分支的目标（当前目录 / 已有 worktree / 新建），选择只作用于下一次首句，发送时才 checkout 或建 worktree，待选未落地时底角改显示目标分支并加 `*`；会话管理屏的工作区栏按 cwd 所属仓库的主 checkout 分组：子目录与 linked worktree 都归主 checkout（宿主统一从 cwd 推导：读 `.git` 指针与 `commondir`，不起 git 进程，也不看适配器是否声明 worktree），非 git 目录退回自身，同名工作区补父目录前缀；`models.list`、`agents.list` 维护全局缓存，选择器按能力位出现，落地页选择只改预选，会话内切换走 `model.set`/`agent.set`/`effort.set`，权限档位随会话快照下发、切换走 `permission.set`，都由 `session_updated` 确认。状态行四段与 `/model`、`/agents`、`/effort`、`/permission` 共用屏幕级浮层，`Shift+Tab` 在目录内循环；缺能力时落地页、状态段与命令入口一起消失（权限没有落地页入口，`/permission` 必须先有会话）；思考档位挂在模型上（`ModelSpec.efforts` 只列 id），`default` 不进 `SessionMeta.effort`
- **分叉与回退**：点落款的分叉按钮即 `session.fork`，凭 `ShellChange::created` 走与新建相同的附着路径；同一会话只允许一条分叉在途，重复点击报 `ForkInFlight`。`/rewind` 与落款按钮打开同一个列表，用户消息按最近优先，落款进入时预选组内首个用户回合、命令进入时选最近一轮；单击只选中，Enter 或双击才发 `session.rewind`，事件到达后才用该轮第一条用户文本替换草稿；运行中、投影不全或未知回合由前端拒绝
- **请求与会话数据**：待处理请求随会话保存，应答中标记、失败恢复、结算清理；停放会话的请求回合完成进注意力队列，附着即清未读。待办、子代理、状态字段按整表快照保存；重命名/删除由适配器执行，前端只依事件更新表项
- **能力解析**：适配器声明经树解析成有效集；硬前置缺失阻断节点及其下游，软前置缺失保留能力并记降级，planned 永不生效，未知 id 与未知域进诊断。UI 与前端的全部门控只认有效集（`AppState::has`），`capabilities.changed` 重算并与上一份有效集比对，触发目录缓存与保留策略的升降档
- **动作与注意力**：`ActionKind` 与 `ActionSpec` 只保留动作级前置，按键位、命令、菜单、面板、帮助各个面自行查有效集；注意力优先级为审批 > 问卷 > 计划评审 > 回合完成，附着会话内联展示，停放会话只记未读。目标 `active` 期间回合完成不入队也不通知，留到目标暂停/受阻/达成那一次
- **通知与退出**：通知不进栈，是角标；收到 `Exited` 后恢复终端并退出，不重连、不缓存
- **编排接线**：`OrchHost` 实现 `SessionRead` 端口，观测已应用的适配器事件，把 `OrchEffect` 翻成 shell 命令并记命令 id；应答回来后推进派遣管线与监听。补历史走 `Shell::load`（不附着、不登记查看者，补完 `release_load`），worktree 交给后台 worker。RCIP 的 11 个 `agent_*` 工具经 `orch/tools` 把调用体变成 `OrchRequest`，写工具只回受理；最终结果由 `OrchHost` 的路由表折成通知，`app/ui_loop` 每帧经 `deliver_orch_notices` 注入发起会话。契约与工具面见 [Agent-Teams.md](./Agent-Teams.md)

列、浮层栈、`Ui::sync` 对账与窗口叠放规则见 [ui/window-model.md](./ui/window-model.md)

## 7. 渲染

app 主循环消费任何输入、适配器事件/应答或后台结果后都合成一帧，不维护跨层脏标记；动画、流式节流与倒计时由 `wants_frame` 按时间补帧

一帧：RenderTree → 布局（约束 + 文本测量）→ 绘制 → 命中图 → 图像 → 光标 → `ratatui` diff

- **单次合成**：各视图 `View::render` 只出 `Surface`（树、浮层几何、caret 与光标形状），浮层与通知由 `Ui::render` 叠上，整帧只 `render` 一次；节点原语、构件清单与版面见 [ui/components/README.md](./ui/components/README.md)
- **列**：`WindowManager` 持有屏、宽度权重、返回栈与列内子屏，`layout()` 出整帧矩形；`Ui::render` 用横向 `Stack` 排 `Length(w)` 加一列 `│`，列里再按宿主报出的槽位叠子屏。分隔线整列可拖，浮层叠焦点列，请求面板由各列对话自己画，光标只取焦点视图；详见 [ui/window-model.md](./ui/window-model.md)
- **节点不借屏状态**：`Scroll` 与 `Virtual` 自带 `Rc` 共享状态，行来源随节点持有；屏不在节点里留可变借用，浮层才能同帧叠加
- **样式叠加**：写字形时把 span 样式 patch 到目标格（未设颜色继承、修饰符累加），`fill` 才整体替换；文字不会把 Block、选中行或图片占位的背景打洞
- **转录**：预换行成 `Row` + 行高缓存，只把可见窗口写入 Canvas，屏外行用固定高度占位；长转录禁止用 `Paragraph`，该路径每帧重新换行
- **光标**：`Surface` 给屏自己的 caret，浮层给焦点层的 caret，合成后统一定位；终端负责 DECSCUSR、空闲隐藏与退出恢复
- **图片顺序**：buffer → 图像带外层 → 光标 → flush；放置按 `(id, surface, rect, source)` 复用。窗口变化会丢 placement：图像层记住上一帧画布尺寸，一变就清记录重发，否则矩形没变会走复用、图一直空着；Sixel 下画布指纹变化也要用缓存载荷重画，否则文本 diff 会在图上留空格洞
- **stderr 收口**：进备用屏前把进程 stderr 指到临时目录的 `agent-tui.stderr.log`，终端会话结束或 panic 时还原；三方库的 `eprintln!` 不再糊到帧上，panic 消息先还原再上屏

## 8. 输入与鼠标

- **归一化**：`Key`、`MouseDown/Move/Up`、`Wheel`、`Paste`、`Focus`、`Resize`；终端差异在 `terminal` 内消化
- **终端后端**：Unix 用 crossterm；Windows 开 `ENABLE_VIRTUAL_TERMINAL_INPUT` 与 `DECSET 9001`，由终端层解析 win32 记录、CSI/SS3、SGR 鼠标、focus 与 bracketed paste；9001 宿主把报文拆成逐字符记录时按 decomposed 重组。下划线颜色 SGR 58 写成冒号子参数，crossterm 默认的分号写法会被不认 58 的终端当成变暗（`2`）。宿主不认图片探测查询时会把应答也降级成逐字符合成记录漏回，重组器按 `CSI ? … c` / `CSI … t` 识别后交给探测消费
- **显示与帧**：全屏 TUI 用 alternate screen 与鼠标跟踪；事件驱动整帧合成、终端按格 diff 抑制输出，每帧包 `DECSET 2026`，正常退出与 panic 共用恢复序列
- **剪贴板与 OSC**：OSC 52 + arboard 回退 + tmux 透传；OSC 8 超链接与 OSC 2 标题由终端层构造并清洗控制字符。标题跟焦点列的会话或屏名，`TerminalSession` 记住已发值、每帧只写一次，`suspend`/`resume` 后重发、退出清空
- **路由**：按焦点/悬停 → 根命令 → 指针归属 → 浮层栈顶 → 拖拽调宽 → `Ctrl+B` → 列 → 焦点列视图分派，只被一个节点接手，浮层阻断穿透；结构变更只收集成 `Op`，由 `Ui::apply_ops` 统一执行，下一条重取 `FocusPath`。挂起先于根命令吞掉全部输入，退出确认只让自己的浮层接消息；完整链路见 [ui/window-model.md](./ui/window-model.md)
- **Vim 输入**：`vim` feature 默认开启，`Editor` 内的 `editor/vim.rs` 持普通/插入/可视状态与寄存器；`Ui::dispatch` 在生命周期锁之后、根命令之前把 `Effect::Key`、`Action::Escape`、普通模式下的 `ToggleReplace` 经 `FocusEdit::Vim*` 落到当前输入位。只对提示词草稿启用；草稿在正文前标出当前模式（`NORMAL`/`INSERT`/`VISUAL`/`V-LINE`，六列定宽，全屏草稿没有提示符时标签就是头部），普通/可视模式的裸字符归 Vim，Enter/Tab/BackTab/方向键/退格/Delete 仍走原动作；插入模式 Esc 只回普通模式，普通模式无待决命令时 Esc 继续走清草稿/返回/关浮层。`/vim [on|off]` 与 `[ui] vim` 共用 `UiAction::SetVim`，启动时由 app 按配置下发。动作范围按纯文本算，再经原子扩边；插入会话内的修改合并成一步撤销。空草稿的 `/` 例外按字面插入，后续整行交给普通编辑，保证 Normal 下也能直接敲 `/vim` 等斜杠命令
- **键位**：单组合键 + 上下文栈；保留键不可覆盖；同上下文冲突报错；配置文件留 L7
- **鼠标状态机**：按下同时记录命中区与文字锚点；1 格 / 500ms 阈值区分点击与拖拽；双击选词、三击选行；右键复制选区；`Esc` 取消。按下点有命中区但无文字锚点时，越过阈值只发 `DragOver`、松手发 `Drop`，不补 `Hit`；`Esc` 与失焦补 `DragCancel`。文件树据此把行拖到输入卡并插入 `@path`。拖选越过可见范围只报方向：输入位报 `Drag`、正文报 `SelectionDrag`，都由宿主每 50 ms 推进一行；正文的端点由 app 主循环在滚动后的帧上钉住。词边界按 UAX #29，连字符粘合前后词，汉字/假名按同脚本连串
- **复制语义**：拖选、双击、三击、Shift+click 只建选区；有选区时 Ctrl+C 或右键才复制，复制完收起。无选区时 Ctrl+C 走 `InputEffect::ControlC`，沿焦点链清空、取消或关屏；右键只复制。选区用逻辑坐标（region id + 字节偏移）加每帧行映射，限定在按下点所在 surface；完整规则见 [ui/components/input.md](./ui/components/input.md)
- **粘贴**：入口清洗 ANSI/控制符/CRLF/marker；正文里的 win32 按键记录解回文本（抬起丢弃，CR+LF 折成一个换行）；8 MiB 截断；不主动读系统剪贴板
- **输入原子**：`Editor` 支持内联原子——显示文字直接进缓冲区，区间旁注记录色调与宿主载荷；caret 与编辑不进入区间内部，移动、点击、双击选词、退格/Delete、kill 全按整枚，撤销快照随原子往返，历史召回退化为显示文字；发送时宿主经 `expand` 内联替换或旁路收集。输入位多行路径按区间切段着色调色，单行窗口不切段。场景（长粘贴、图片、`@skill`）后续接线
- **外部编辑器**：`Ctrl+G` 或 `/editor` 挂起终端（暂停投递、恢复 raw/备用屏），Unix 交给 `$VISUAL`/`$EDITOR`，Windows 开新控制台；读回上限 8 MiB，作为一次可撤销的草稿替换
- **悬停与会话屏**：编辑态不因悬停聚焦，命中区上仍派发 `Hover`；会话屏焦点在工作区栏、列表、搜索栏间轮转，指针路过不改焦点；搜索栏是焦点而非模态，`Esc` 先清词、再回列表、最后离屏；列表单击只选中、双击才进入
- **IME**：终端原生组合，前端把 `CursorRequest` 停在输入框 caret

## 9. 媒体

- **统一产物**：`Artwork::{Lines, Raster, Image}`；media worker 按请求格像素算出占格 `cells`，`ui` 的行高与预览定位只读它；`ui` 把文本转 `TextNode`、栅格与图片转带载荷的 `ImageNode`
- **图像载荷**：`Frame` 收集 payload id → `Arc<ImagePayload>`（像素 + 可选预编码 + 质量档 + 预算档）；放置给完整矩形、可见矩形与源像素矩形，`terminal` 经 `Frame::image_payload` 发射，不依赖 `media`
- **数学**：RaTeX 解析/布局 → `DisplayList` → 文本网格或 tiny-skia 栅格；行内公式的 Unicode 线性化也在 worker，缓存键 `(源, 宽度, 主题)`
- **Mermaid 与宿主 SVG**：解析/布局 → 图 IR → Unicode 框线，或 SVG → resvg 栅格；栅格按终端格高换算 em 等比锚定，宽上限正文宽减 4、高上限 52 行，小图不放大。Mermaid 先收成前景/背景两色再栅格，产物标 `ImageQuality::Mono`；其余类型回退代码块
- **图片**：blob、内置资产、本地文件统一进 `ImageResolver`：解码 → 2048 边工作副本 → 按目标像素盒适配/缩放/裁剪/着色；`assets/assets.toml` 按目录声明 `ladder`/`tiers` 配方、尺寸档、主题变体与 Sixel 参数，运行期以 `group/id` 查注册表；资产按变体与 16–64px 阶梯复用编译期预编码，尺寸差太多才运行时栅格化
- **发射与降级**：编码在 `terminal` 的 worker 组完成（≤2 路），帧内只查已就绪载荷，未就绪或失败画加载/原因，不阻塞绘制。Sixel 按 `ImageQuality` 选色板（`Mono` 走 `two_tone_sixel`），按 `ImageClass` 取预算，部分可见只编码可见条带；超预算先试色板阶梯，再按 `sqrt(上限/实际)` 降采样到下限，输出与前档相同即停
- **滚动**：滚动只改可见与源像素矩形，终端按裁剪缓存重编码可见条带；`TerminalSession::image_stats` 给出单帧字节与耗时
- **协议**：`TerminalCaps.image` 是能力位契约；auto 或图形协议时进界面后异步探测 DA1 与 `CSI 16 t`/`CSI 14 t`，显式 halfblocks/none 不发；探测响应（含被旧宿主降级成逐字符合成记录漏回的）由输入解析器消费，不进按键流；协议发射与清理只在 `terminal`
- **模式与预算**：`MediaMode::{Auto, Text, Graphics}` 在设置屏切换，`[keys]` 可绑 `cycle_media_mode`；Auto 下数学栅格优先、Mermaid 文本优先，块内点击可覆盖，非协议终端回落文本；结果按回合收敛。预算：blob 32 MiB、工作副本 96 MiB、解析成品 16 MiB、UI 成品 64 MiB、终端编码缓存 32 MiB；单图按 `Photo`/`Mermaid`/`Math` 三档 1 MiB / 512 KiB / 512 KiB，缩放下限 50% / 75% / 75%；帧预算 2 MiB 三档共享，放不下顺延到下一帧
- **几何与预览**：缩略图格盒、预览占内容区比例与硬上限都在 `[ui.image]`；`TerminalSession::cell_px` 统一解析配置/探测/兜底，UI 每帧读同一值；几何变化按新格盒重请求，不重编旧载荷。可见矩形只由 `picture::preview_window` 给出，渲染与滚轮锚点共用一份算术
- **惰性初始化**：首次遇到公式/图表才加载字库与引擎；worker 有界，结果按代际取消

### 9.1 构建开关

`media` 是编译期 feature，默认开启，`agent-tui` 转发给 `ui`、`terminal` 与 `shell`。关闭后 `tui-media`、`resvg`、RaTeX、`image`、`icy_sixel` 都不进依赖图

- **终端**：`TerminalCaps.image`、图片字段、DA1/`CSI 16 t` 探测、Sixel 发射与清理整体消失；探测应答仍被输入解析器吞掉
- **UI**：`MediaStore`、媒体行、图片浮层与媒体 API 移除；行模型改带 `Placeholder`，图片、块级公式、Mermaid 画同尺寸虚线框，行内公式显示 LaTeX 源码，宿主 SVG 按文本折叠；媒体设置项与循环媒体动作不存在
- **app**：`media`/`blob` 模块、媒体 worker、`--image-protocol`、`[ui] media_mode`、`[ui.image]` 与 `[ui] avatar` 的解析整体门控；头像启动前校验 `group/id` 与 tiers 配方，缺失即报错退出；配置文件里的这些项被忽略且不删除
- **行为**：默认构建零变化；历史会话里的媒体内容按占位安全降级，协议与投影不变

## 10. 适配器进程

- 由 `adapter::start` 启动，命令来自 `--adapter` 或配置，不扫 PATH；stdout 专属协议，stderr 进有界诊断缓冲并默认脱敏；单适配器，更换即重启
- 生命周期 `spawn → handshake → running → exited`，握手超时、major 不兼容、命令缺失都报错；握手后返回命令、事件、类型化应答三条通道
- 响应按 `CommandId` 关联，迟到丢弃，超时产生 `TimedOut`；坏帧与未知事件按严格模式终止，监督线程报告退出码与信号

## 11. 配置、主题与通知

- 优先级：`--config` > `RIKKA_TUI_CONFIG` > 平台用户配置 > 内置默认。Windows 用 `%APPDATA%\agent-tui\config.toml`，Unix 用 `$XDG_CONFIG_HOME/agent-tui/config.toml`
- 段：`[adapter]`、`[ui]`（主题、语言、鼠标、媒体模式、头像、通知、代码着色）、`[ui.image]`（协议、几何、格像素、帧预算）、`[ui.image.photo|mermaid|math]`（单图上限与缩放下限）、`[ui.file_picker]`、`[inject]`（落地页 RCIP 自动注入、时间上下文）、`[orch]`（审批与提问开关、可见/可操作范围、资源白名单、子代理上限）、`[keys]`；未知键忽略，坏字段逐项回退
- 写回只改设置屏管理的 `[ui]` 与 `[inject]` 键，保留注释、未知键与其他段，失败保留内存值并提示；键位覆盖与适配器命令只走配置文件，鼠标下次启动生效
- 启动配置：独立只读的 `startup.toml`，普通启动不使用；优先级 `RIKKA_TUI_STARTUP_CONFIG` 路径 > 进程当前目录 `startup.toml` > 用户配置目录 `startup.toml`（与 `config.toml` 同根）> 可执行文件同目录 `startup.toml`。逐层取第一个解析成功且至少有一组有效 `[[kernel]]` 的来源；坏文件或零有效组告警后回退，四层都无有效组时 `/kernel` 不注册（补全、帮助、快捷键不出现，手打按普通文本）
- 环境变量展开：`config.toml` 与 `startup.toml` 的字符串字段支持 `${VAR}`，`RIKKA_TUI_EXE_DIR` 恒为当前可执行文件所在目录并注入适配器子进程，其余变量查进程环境；未定义或格式错误的引用原样保留并告警
- 启动组：`[[kernel]]` 条目字段 `id`（必填单 token，重复时后写者胜）、可选 `description`、`args`、`cwd`、`env`；`args` 是重启后的完整命令行参数（不含程序名，不合并当前参数），`cwd` 相对路径按 `startup.toml` 所在目录解析且须是已有目录，`env` 叠加当前进程环境同名覆盖；坏条目逐项告警丢弃
- `/kernel`：只在存在有效启动组时可用，不依赖适配器能力位；无参开选择器，`/kernel <id>` 直达确认，未知 id 报错。确认后结束当前会话、恢复终端，入口按该组 `args`/`cwd`/`env` 在进程内重新开始一次普通启动（Windows 不另起进程：同一控制台的输入缓冲区会被父进程留在 stdin 上的阻塞读抢走，子进程收不到点击和按键）；不持久化选择、不注入内部标记，重启后就是一次普通启动。命令行 `--kernel <id>` 启动时直接套用该组，未知 id 报错退出，其余参数被启动组的 `args` 替换
- 主题：内置 purple（六花紫，默认）、light 与 dark，`themes/<name>.json` 以 `base + colors` 覆盖语义色；语言内置 zh-CN/en-US，`auto` 跟系统 locale，运行时切换，不适配器文本
- 通知：`shell` 产生候选，app 按 off/on（开启时仅终端失焦时通知）、焦点与终端能力过滤；`terminal` 选 OSC 777/99/9 或 BEL，tmux 只透传 OSC；回放、取消、失败不通知；挂起与退出确认期间 UI toast 与终端通知一并抑制
- 前端不写 transcript、不写会话日志；适配器负责存储与写互斥

## 12. 测试

验收见 [requirements.md](./requirements.md) NFR-6 与 [terminal-e2e.md](./terminal-e2e.md)
