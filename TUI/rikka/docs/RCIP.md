# RikkaTUI Model Capability Injection Protocol（RCIP）技术手册

RCIP 是带内能力调用协议：Rikka-TUI 与模型通过解析助手正文里的 RCIP 标记工作，需要回灌的结果作为普通提示词送回模型。代价是协议文本占提示词，收益是不改适配器、不依赖各家原生 tool calling/Agent 实现

协议 crate `tui-rcip` 只搬运文本，不认识具体工具，不做 IO，不碰终端；适配器不参与协议

## 1. 组成与数据流

```text
ContentBlock::Text（助手正文增量）→ tui-rcip::Stream
  → SessionProjection::HostCall → HostCallRequest
  → app::rcip::execute → HostCallResult
  → settle_host_calls → Shell::submit_host_results
  → AdapterCommand::Prompt(FollowUp) → 模型下一回合
```

| 层 | 位置 | 职责 |
| --- | --- | --- |
| 协议 | `crates/rcip` | 信封常量、增量解析、工具表校验、brief/结果消息、提示词归类 |
| 前端 | `crates/shell` | 投影里解析、落 `HostCall` 与注入条目、收尾交付、回填与回灌 |
| 应用 | `crates/app/src/host/rcip.rs` | 编译期工具表、执行器、提示词文件 |
| 展示 | `crates/ui` | `/rikkatui` 入口、宿主卡、注入行、按 `kind` 走媒体层、按 `key_field` 取摘要、按 `detail` 铺结果全文 |
| 模拟适配器 | `crates/mock-adapter` | 生成 RCIP 脚本、识别结果信封，支撑 PTY/E2E |

`rcip` 不依赖任何内部 crate；`shell` 只依赖 `model` 与 `rcip`；`ui` 不依赖 `rcip`，只认 app 下发的 `name → kind + key_field` 与前端导出的两个注入来源；`mock-adapter` 可直接用 `rcip` 组报文

## 2. 线格式

### 2.1 信封与工具块

| 常量 | 字面值 | 用途 |
| --- | --- | --- |
| `START` | `<｜rcip_start｜>` | 调用信封开始 |
| `END` | `<｜rcip_end｜>` | 调用信封结束 |
| `RESULT_START` | `<｜rcip_result_start｜>` | 回灌信封开始 |
| `RESULT_END` | `<｜rcip_result_end｜>` | 回灌信封结束 |
| `BRIEF_START` | `<｜rcip_brief_start｜>` | 协议说明开始 |
| `BRIEF_END` | `<｜rcip_brief_end｜>` | 协议说明结束 |

工具标记由工具名派生：`tool_start(name) = <｜{name}_start｜>`，`tool_end(name) = <｜{name}_end｜>`

工具名小写 ASCII 字母开头，后续只允许小写字母、数字、下划线；`rcip` 与 `rcip_result` 保留

```text
<｜rcip_start｜>
<｜工具名_start｜>
调用体
<｜工具名_end｜>
<｜rcip_end｜>
```

结构约束：

- 信封只出现在助手正文，信封之外都是普通回复，不执行
- 标记像 HTML 标签：行内、缩进、紧贴前后文字都算，只要标记自身完整；标记中间不能有换行
- 一个信封可放任意多个工具块，顺序执行，不嵌套
- 每个工具块的开闭标记同名；调用体可空，是工具原始输入，协议不解释，只在闭标记处去尾部空白、保留行内缩进；开标记后紧跟的一个换行属于排版，不进调用体
- 合法工具标记形状的 `<｜...｜>` 按结构处理；其余 `<｜...｜>` 只是普通文本，信封里出现它就是结构错误
- 信封可空，直接关闭，不产生调用；独占一行的信封，结束标记后紧跟的一个换行属于排版，不进正文

标记不要求独占一行，也不要求缩进对齐；判定只看标记本身。围栏只保护信封之外的正文：``` 或 ~~~ 开头的行切换围栏，围栏内标记是文本；信封结构位置不认围栏，信封里工具块之外出现围栏符号判结构错误；工具块内部的围栏只是调用体原文

### 2.2 结果信封

结果信封与调用信封同形，每个工具块内是一行 JSON：

```text
{"id":"<turn>:<seq>","status":"ok","text":"..."}
```

- 一次回灌只发一个结果信封，块按调用顺序排列
- 每块一条 JSON，`id` 是调用条目 id（`<turn>:<seq>`，回灌后靠它对回卡片）；`status` 为 `ok` 或 `error`，`error` 多一个 `code`
- `text` 编码前去掉尾部空白，空文本合法
- 转义只处理 `"`、`\`、换行、回车、制表与控制字符；非 ASCII 原样输出
- 结果信封结尾不带换行
- 阻塞交付时结果信封后面再接一个多智能体事件信封，中间空一行；`classify_prompt` 产出 `PromptKind::ResultWithEvents { result, event }`，落投影时拆成 `rcip.result` 与 `orch.event` 两条
- 读取侧 `parse_result_message` 拆回 `{ id, tool, status, text }`；起止标记、块闭合、任一字段缺失都判整段无效，调用方维持既有卡片状态

### 2.3 说明信封

`/rikkatui` 的说明来自 `crates/rcip/prompts/brief.md`，工具清单由 `brief()` 渲染：

```text
- 工具名 — 一句话摘要
  用法工具：get_工具名_guide_line
  返回值：仅失败时返回错误
```

`返回值`只在 `OnError` 与 `Never` 时出现，`Always` 不标；空表写 `（无）`。`brief_with(registry, request)` 在说明末尾空一行拼上用户要求，要求为空只发说明。`brief_selected(tools)` 与 `brief_with_selected(tools, request)` 用同一模板只列选中的工具，调用方按能力与策略过滤后用它们

说明是普通用户提示词，每次 `/rikkatui` 注入，不常驻。`[inject] rcip_brief = true` 时，落地页首条消息即使不走 `/rikkatui` 也自动带上说明；工具表为空时不注入

### 2.4 时间上下文

每条用户消息可前置一行时间上下文，`time_context(time)` 生成信封，`time` 由 app 按本地时区格式化：

```text
<system-reminder source="rikkatui">The time is 2026-12-06T16:11:57+08:00[Asia/Shanghai] now.</system-reminder>
```

时间戳是 RFC 9557 风格，带偏移与 IANA 时区名；取不到时区名时省略方括号，读不到偏移时两者都不写。时区名在启动时捕获，偏移按条现读，跨夏令时不会差一小时；`tui-rcip` 只负责信封格式与识别

时间上下文独占一行，后接换行与用户正文；没有换行时按普通文本处理。`classify_prompt` 先剥掉它再归类其余内容，`ClassifiedPrompt.time` 返回信封原文。RCIP 结果回灌不注入；首行是 `/xxx` 的适配器命令也不注入，命令名必须留在首行

### 2.5 多智能体事件

宿主把会话状态变化作为一条普通提示词注入，信封由 `orch_event_message(body)` 生成，`source` 为 `rikkatui.orch`；`classify_prompt` 剥掉时间上下文后认它，产出 `PromptKind::OrchEvent`，首尾不闭合按普通文本

正文形状、注入档位与不占回灌轮次的处理见 [Agent-Teams.md](./Agent-Teams.md)

## 3. 增量解析

### 3.1 状态机

| 状态 | 行为 | 离开 |
| --- | --- | --- |
| `Outside` | 围栏行切换围栏；`START` 进信封；其余当正文 | 见到 `START` |
| `Envelope` | `END` 回 `Outside`；工具开标记进 `Tool`；其余判结构错误 | 见 `END` 或进 `Tool` |
| `Tool` | 同名闭标记产出一条 `Call` 回 `Envelope`；`END` 回 `Outside` 并判未闭合；其他合法工具标记判结构错误；其余内容进调用体 | 闭标记、`END` 或错误 |
| `Discard` | 吞到 `END` 回 `Outside`，不产出正文 | 见 `END` |

扫描单位是标记而不是行：正文里的 `<` 先压住，直到能判定是标记还是普通文本

### 3.2 标记识别与压住

标记可以在正文任意位置，解析器按字符推进，不用等到换行。流式 delta 可能把标记切成两半：`<`、`<｜`、半个名字、只到了一半的 `｜` 都先压住，等后续字符够了再判定；证伪就按文本交出。名字超过 128 字节还没等到 `｜>` 也按文本处理，不会无限压住

围栏仍按行首判定：`Outside` 的行首可能是围栏（`` ` `` 或 `~` 开头且不足三个字符）时先压住，判定为围栏就立刻取反并整行交出。围栏判定简单取反、不分嵌套，带语言名的 ` ```rust ` 也算围栏；信封里不认围栏

### 3.3 结构与拒绝

| 情形 | 结果 |
| --- | --- |
| 回合结束时仍在 `Envelope` 或 `Tool` | `Rejected(Unclosed)` |
| 信封里出现普通文本、错误闭标记、嵌套开标记 | `Rejected(Malformed)` |
| 工具块里出现另一个合法工具标记 | `Rejected(Malformed)` |
| 工具块没关先见到 `END` | `Rejected(Unclosed)` |
| 已拒绝后信封仍未结束 | `Discard`，不再产出第二张 Notice |

拒绝后调用体整段丢弃，一个字都不漏回正文。前端把两种原因映射为 `rcip.unclosed` 与 `rcip.malformed` 提示

### 3.4 结束与等价性

`finish()` 三件事：缓冲区剩内容按完整输入处理（即使没换行）；仍在 `Envelope`/`Tool` 补一条 `Unclosed`；重置状态与围栏

解析按标记推进，调用体在闭标记处才交出；正文 delta 任意切分必须得到相同的正文、调用与拒绝结果，测试覆盖逐字符切分、行内标记跨 delta、围栏跨 delta、32 连块、256 KiB 体与空体

## 4. 工具表

### 4.1 `ToolSpec`

| 字段 | 约束 |
| --- | --- |
| `name` | 见 §2.1；唯一，不与信封名或派生 guide 名撞车 |
| `summary` | 非空、单行，brief 清单的一句话 |
| `kind` | 不校验；UI 认不得就按文本，目前只有 `svg` 有专门渲染 |
| `key_field` | 可空；载荷是 JSON 对象时取该字段展示，缺省或解析失败显原文 |
| `guide` | 非空，用法工具返回的正文 |
| `feedback` | `Always` / `OnError` / `Never`，执行后是否回灌 |

注册即校验，`Registry::new` 违反任一约束 panic，坏表在测试或启动时暴露

每个工具自动获得 `get_<name>_guide_line`；模型先调用法工具拿规范再调主工具。用法工具不能注册为普通工具，调用体留空、body 忽略

### 4.2 查表

- `get(name)`：主工具
- `iter()`：按注册顺序
- `primary_of_guide(name)`：从 `get_x_guide_line` 反查 `x`
- `feedback_for(name)`：主工具用配置策略；用法工具与未知工具一律 `Always`

`Always` 兜底让 `unknown_tool` 回到模型，可改名重试

### 4.3 回灌策略

| 策略 | 成功 | 失败 | 适用 |
| --- | --- | --- | --- |
| `Always` | 回结果 | 回错误 | 模型必须看到输出才能继续 |
| `OnError` | 不回 | 回错误 | 成功已在卡片上可见，不想多烧一轮 |
| `Never` | 不回 | 不回 | 成功与失败都不需要模型知道，慎用 |

`Never` 会让模型失去失败信息；当前没有工具使用它

### 4.4 阻塞返回

所有 RCIP 工具都是阻塞返回：调用结果未定期间，发往发起会话的一切上下文注入先扣住，模型不会因别的注入提前开工；结果（读工具立即、`agent_spawn` 等管线收尾）齐了，与扣住的注入合成一条提示词一次交付

扣住的范围不止派遣窗口：发起会话正跑着一回合时到达的注入同样先攒着，回合收尾时与回灌合成一条提示词。否则事件会排在结果前面，模型在自己的回合里看不到刚发起的那批调用的结果，只能重复发读调用去探

阻塞期间用户发消息视为打断：工具结果作废、卡片标 `Undelivered`，用户消息照常发出；扣住的注入不丢弃，随后作为独立事件注入放行。打断不撤回已发出的命令，派遣建出的子代理照常运行

### 4.5 清单过滤

brief 只列当前能力与策略都允许的工具；过滤只影响清单，用法工具不受影响，改名调用仍可解析

说明按会话渲染：能力变化或策略修改后重新 `/rikkatui` 即可刷新清单；编排工具各自的进表条件见 [Agent-Teams.md](./Agent-Teams.md)

## 5. 前端内部生命周期

### 5.1 解析位置

只有 `ContentBlock::Text` 的增量进 `Stream`；思考、原生工具调用、diff、文件等不参与，原生 tool calling 与 RCIP 是两套机制。每回合惰性建一个 `Stream`，同回合的正文分段共用，信封可跨多个文本块

### 5.2 条目

`TranscriptItem::HostCall { id, tool, body, outcome }`：`id` 是 `<turn>:<seq>`，同一事件序列重建不变；`body` 原样保存（开标记后紧跟的一个换行除外），展示层折叠

| 结局 | 含义 |
| --- | --- |
| `None` | 等宿主执行 |
| `Ok { summary, detail }` | 成功，`summary` 是结果首个非空行（最多 200 字节）；`detail` 是回灌信封里的全文 |
| `Error { summary, detail }` | 工具自报失败，`summary` 只有失败码；`detail` 是失败原因，随回灌文本回来 |
| `Undelivered` | 回合失败、被取消，或用户发消息打断了阻塞等待 |
| `Replayed` | 回放重建，尚未遇到结果信封；没有信封可补时展示不声称状态 |

源文本里的标记与调用体不进正文，`HostCall` 取代它们的位置

### 5.3 收尾与交付

1. 收到回合终止事件，先 `finish_rcip` 冲掉最后一段与未闭合状态
2. `TurnCompleted`：`take_host_calls` 交付本回合所有 `None` 调用，每回合一次
3. `TurnFailed`：`abandon_host_calls` 把 `None`/`Replayed` 标成 `Undelivered`，不执行
4. 回放重建标 `Replayed`，不执行；同回合后来实时收尾时恢复成 `None` 并交付，结果信封回来则恢复真实结局。附着缓冲期间收尾的回合，历史合并后统一交付

交付发生在回合成功结束之后，失败回合里的调用永远没有副作用

### 5.4 回填

- `settle_host_calls(reports)` 按 `id` 找卡片，未知 id 忽略
- 结局没变就跳过；变化时更新 `end_ms`、条目成本与回合 `revision`，只重建受影响的行
- 回灌信封回来时（`push_user` 认出 `PromptKind::Result` 或 `ResultWithEvents` 的结果段），按 id 把每块的全文补进 `detail`；回放时顺带恢复状态与摘要，工具名对不上就忽略
- 卡片折叠只留首行或失败码，全文在展开态；模型始终拿回灌文本

### 5.5 回灌

`Shell::submit_host_results`：检查 `chat.stream`、`prompt.send` 与 `prompt.delivery` 能力；同会话连续回灌超过 10 轮报错；`result_message` 组一个结果信封，只装要送回的条目，每块带条目 id。`events` 参数非空时接一个多智能体事件信封，一条提示词一次交付；作为 `Prompt` 命令、`FollowUp` 投递发回适配器

轮次按会话计数，任何用户提示词清零，提示词没送出去（失败或超时）退还这一轮；被拒时卡片已回填，结果仍在，只是不再送模型

用户发消息打断阻塞等待时，`Shell::cancel_pending_host_calls` 把该会话还没回填的调用标 `Undelivered`；迟到的派遣结果发现窗口已关，直接丢弃，不再回填也不回灌

### 5.6 转录预算

`HostCall` 成本算 `id + tool + body + summary + detail`，超长调用体裁到所在整轮；解析暂存区容量超过 256 时直接丢弃

### 5.7 转录里能看到什么

信封不可见：标记与调用体被 `HostCall` 取代，拒绝内容也不漏出

`/rikkatui` 说明、回灌结果、时间上下文与多智能体事件都是普通提示词，适配器会发 `user_message`；前端落投影前按线格式认出（`ClassifiedPrompt`），注入内容都不进 `User`：

| 提示词 | 转录里的样子 |
| --- | --- |
| 说明 | `Context { source: "rcip.brief" }` 只装信封原文；随行要求另落一条 `User` |
| 回灌 | `Context { source: "rcip.result" }`，整段进上下文；对话屏不画，结果只在工具卡片里看 |
| 阻塞交付 | 结果段落 `rcip.result`、事件段落 `orch.event`，同一条提示词里两条上下文 |
| 时间上下文 | `Context { source: "time.context" }` 只装信封原文；随后的用户正文另落一条 `User` |
| 多智能体事件 | `Context { source: "orch.event" }` 只装信封原文 |

认标记只按整行且要求闭合，正文里提到标记仍是普通文本；认不出的照旧落 `User`。分类后，历史弹窗、回退草稿、分叉与回退资格只认真正的人话

## 6. app 执行

### 6.1 组成

`crates/app/src/host/rcip.rs` 持静态 `TOOLS` 表、`Registry` 与 `execute`；`app/bridge.rs` 管批量执行、回填与按策略回灌；`orch/blocking.rs` 持阻塞窗口，扣住结果未定期间的注入；`app/ui_loop.rs` 启动时下发 `name → kind`；文案在 `crates/app/prompts/<tool>/{summary,guide}.md`。`registry()` 每次从静态表构造，无状态

### 6.2 `execute`

1. 查 `primary_of_guide`：用法工具直接返回 guide，忽略调用体
2. 查主工具，查不到返回 `unknown_tool`
3. 按 `spec.name` 分派，没写分支落 `not_implemented`
4. 返回 `CallResult { tool, status, text }`
5. `agent_spawn` 受理时不产生结果正文，只标记 deferred：卡片保持执行中，等阻塞窗口收尾回填

执行必须廉价可重复；重活（SVG 栅格化、图片解码）交给媒体线程

### 6.3 现有工具

| 工具 | `kind` | 回灌 | 输入 | 成功 | 失败 |
| --- | --- | --- | --- | --- | --- |
| `echo` | `text` | `Always` | 任意文本 | 原样返回调用体 | — |
| `svg_viewer` | `svg` | `OnError` | 完整 SVG 文档 | 空文本，图上卡 | `svg.empty` / `svg.source_too_long` / `svg.rejected` |
| `agent_*` | `text` | 全部 `Always` | 见 [Agent-Teams.md](./Agent-Teams.md) | 读回 JSON，写回受理或派遣结果 | 编排失败码 |

`echo` 是回路测试工具，默认不编译：`--features echo` 才注册，brief 也只列已编译工具

`svg_viewer` 的 `execute` 只跑 `tui_media::svg::check`：空文档 `svg.empty`；超 64 KiB `svg.source_too_long`；含 `foreignObject`、`image`、`href`、`script`、`animate` 报 `svg.rejected`。解析失败、尺寸非法、画布分配失败在媒体层，调用已记成功，不回灌，只在卡片上显示失败

`agent_*` 是编排工具族：11 条 `ToolSpec`、调用体、结果 JSON、失败码与事件唤醒都在 [Agent-Teams.md](./Agent-Teams.md)，本文件只管它们的线格式与回灌策略。全部阻塞返回：读工具、`agent_spawn` 带结果回来，`agent_watch`/`agent_unwatch` 与 `agent_send`/`agent_interrupt`/`agent_respond` 的受理回执立即回来

### 6.4 桥接

`run_host_calls` 按会话分组逐条同步执行，每条调用带一次执行上下文（shell、`OrchHost`、发起会话、调用 id 与发命令的出口）：先全部 `settle` 到卡片，再按 `feedback_for` 挑出要送的条目；没有派待在途就一次 `submit_host_results`，一条都不送则直接结束，不占自动回灌轮次；前端拒绝（如超过 10 轮）时结果已落卡，弹错误提示，不再送模型。本回合扣住的注入在这里一并取走、随结果装进同一条提示词；结果送不出去时退回单独注入

派遣受理不落卡：`blocking_open` 开窗，期间到达的通知与后续批次的结果都进窗口；最后一条派遣结果到达时关窗，结果与扣住的事件合成一条提示词一次交付；轮次超限时结果留在卡片上，扣住的事件退回单独注入。窗口不设超时，会话删除即丢弃

用户发消息打断（`blocking::interrupt`）：窗口关闭、结果作废、卡片标未送达，扣住的注入交还调用方，在用户消息发出后作为事件注入放行

编排通知的收集与投递见 [Agent-Teams.md](./Agent-Teams.md)

## 7. UI

### 7.1 `/rikkatui`

保留命令，两种入口：会话内解析命令后的正文，发 `RcipBrief`，app 按能力与策略过滤工具后拼好再发提示词；落地页在能建会话且能发提示词时用 `StartPrompt { brief: true }`，首个提示词带说明，否则按无落点的会话命令吞掉。另可开启 `[inject] rcip_brief`，让落地页的普通首句也自动带说明

会话内命令保留草稿：前端接受后才清空，失败留原文；帮助页与补全只在可发提示词时露出 `/rikkatui`。不带要求只注入说明，带要求时说明在前、要求在后，作为同一条提示词发送，例如 `/rikkatui 画一张 TCP 握手图`

### 7.2 宿主卡

- 标题 `● 工具名(摘要)`，与工具卡共用 `cards/call.rs` 的标题语法；点色即状态（黄执行中、绿完成、红失败），`Replayed` 用暗色点；未送达保留 `· 未送达` 文字
- 摘要跳过前导空行取首行，最多 180 字符，压平后按列宽截断并包进括号，不再另起正文行
- 工具声明 `key_field` 且载荷是 JSON 对象时，摘要与展开都只显示该字段；字段缺失或解析失败回退原文
- 载荷还有后续行或摘要被列宽切掉时，展开铺全文，最多 2 000 行 / 64 KiB，保留原始换行，超出给省略标记
- 结果行 `└` + 摘要：`Ok` 取首个非空行（200 字节），`Error` 只放失败码，空摘要不画
- 展开时结果铺全文：成功的首行仍带 `└`、续行对齐；失败在失败码下面缩进铺原因
- `kind = svg` 时摘要不进标题，正文交给媒体层，图片可点时折叠卡片，展开才显示源码
- 命中键 `host:<id>`；回填只改该行

### 7.3 `kind` 与媒体

`ui.set_host_tools` 启动时一次性收 app 的 `name → kind + key_field` 表；启动后新增工具须重启才认得，未知 `kind` 按文本卡展示

SVG 请求以 `session + id + kind + 源码 + 宽高 + 单元尺寸 + 前景色` 为键，不同宽度、单元尺寸或前景色是不同缓存项；卡片先占 12 行，完成后按实际高度替换，不支持图形时降级半块，纯文本只留文案

### 7.4 提示文案

`rcip.unclosed`、`rcip.malformed` 在 UI 里译成“调用未闭合”“调用格式有误”，不是给模型看的原文。失败卡折叠行只显示失败码，展开才铺原因；SVG 命中细节同时留在回灌 JSON 里

### 7.5 注入与回灌的正文形态

- 说明折叠成一行 `↳ 上下文注入：RCIP 基本信息`（暗色、缩进 2、不挂竖条），点开铺信封原文
- 时间上下文折叠成一行 `↳ 上下文注入：系统时间`，同样点开铺原文
- 多智能体事件折叠成一行 `↳ 上下文注入：多智能体事件`，同样点开铺原文
- 工具结果回灌不是注入：对话屏不画条目，结果回填在工具卡片里；阻塞交付的事件段照旧画 `↳ 上下文注入：多智能体事件`
- 轨迹屏按上下文条目列出，`source` 标 `rcip.brief` / `rcip.result` / `orch.event`，原文可展开；这几类条目都走 `cards/note.rs`，与压缩提示共用折叠键 `note:<turn>:<item>`
- 轨迹屏展开宿主卡时，结果段与对话屏同源：成功铺 `detail` 全文，失败先失败码再原因；没有信封就退回摘要

### 7.6 落款按消息组合并

回灌会开新回合，但展示上算同一条消息：`PromptKind::Result` 开启的回合在投影里标 `rcip_continuation`，并入上一条消息；整条链只在组末画一次落款

- 复制取组内所有助手正文；分叉与回退锚组内第一个有用户消息的回合；用量是组内各回合求和；时刻取组末回合；落款样式与图标规则不变
- `submit_host_results` 送出结果提示词后，把产出这些调用的回合标成 `awaiting_continuation`：等待期间不画落款，避免上一回合的落款在续回合出现前闪一下。下一回合报出用户消息、自己收尾、提示词发送失败，或等待的回合失败收尾时清零；只看到 `TurnStarted` 不足以放行，因为这时还分不清它是回灌还是真人续话
- 组内的中间回合不画落款；失败回合仍是组末，错误行留在原地

## 8. 测试

| 位置 | 覆盖 |
| --- | --- |
| `crates/rcip` | 任意切分等价、围栏跨 delta、未闭合/格式错误、32 连块、256 KiB 体、注册校验、guide 派生、反馈策略、brief 与结果转义、结果信封往返与整段作废、提示词归类、多智能体事件归类 |
| `crates/shell/tests/shell/rcip.rs` | 落条目、注入归上下文、事件注入与轮次清零、收尾交付、失败与打断未送达、回填、回放与恢复、附着、10 轮上限 |
| `crates/ui/tests/frames/` | 卡内无标记、未送达、回放先无状态与信封恢复、折叠/展开、失败码、关键字段、命令路由、草稿保留、帮助门控、落地页首句、注入行（含多智能体事件，工具结果不进正文）、回灌链单落款与按钮传导、SVG 媒体 |
| `crates/app` 与 PTY/mock 脚本 | 工具执行与回灌策略、首句 brief 拼接、真实 PTY 回路、SVG 成功不回灌、RCIP 脚本；编排工具与事件回路见 [Agent-Teams.md](./Agent-Teams.md) |

常用：`cargo test -p tui-rcip`、`-p tui-shell rcip`、`-p tui-ui rcip`、`-p agent-tui --test adapter_pty`、`cargo xtask check`

echo 用例默认不编译，要加 `--features echo`；PTY 用例启动前先 `cargo build -p tui-mock-adapter`（`cargo test --workspace` 会一并构建），缺了直接失败

PTY 用例各自在临时目录里生成配置与数据目录（`APPDATA` / `XDG_CONFIG_HOME`），不读真实用户配置、`inject` 清单或 `worktrees`，也不会写回仓库夹具

## 9. 扩展一个新工具

1. 写 `crates/app/prompts/<name>/summary.md`（单行摘要）与 `guide.md`（完整规范）
2. 在 `crates/app/src/host/rcip.rs` 的 `TOOLS` 加 `ToolSpec`，选 `kind` 与 `feedback`
3. 在 `execute` 的 `match spec.name` 加分支，返回 `Status::Ok` 或 `Status::Error(code)`
4. 需要专门展示时，在 `ui_loop` 的 `kind` 表、`RowBuilder`、媒体请求与命中区各加一处；不需要就复用文本卡
5. 加测试：执行器单测；涉及展示加黄金帧；完整回路加 mock 脚本与 PTY 用例

注意事项：

- 工具名是线协议的一部分，改名会让旧提示词、旧历史与模型记忆里的调用失效；要改就加新工具名
- 调用体语法归工具自己，协议只去尾部空白；参数错误用工具自己的失败码回灌
- 载荷是 JSON 对象且有主字段（路径、命令之类）时用 `key_field` 声明，卡片只展示该字段
- 执行在回合成功结束后自动发生，没有确认环节；文件、命令、网络这类有副作用的工具不能直接接进来，先定确认与权限策略
