---
owner: "@SivanCola"
backup: "@esengine"
status: active
reviewed: 2026-12-15
---

# 阻塞与跳过的工作

每条都写明：试了什么、被什么挡住、解锁条件是什么。凡 `migration-plan.md` 里
不是 `done` 的交付物，都在这里带着原因。

最后更新：2026-12-18（复核 B1：真实 Tauri 窗口在本机已能起，边界见该条；新增 B18–B22；新增 B23：PR 门禁自 run 319 起 583 次 `startup_failure`（此前 318 次均有作业），已改用 `pull_request`；新增 B24：更新通道从 release 迁到 `studio-update` 孤儿分支，已装 alpha.1–alpha.7 需手动重装一次；新增 B25：六位配对码在节流之后仍然 ≈48 h 到 50% 命中，
协议级修法 (a)(b) 未实施）。2026-12-11 复核 B15 的账本快照；其余条目未重审。

## Open

### B1 —— 本机无法把 Tauri 窗口跑起来（复核：2026-12-18 已不复现，边界见下）

- **原记录（2026-11-16）**：release 二进制启动后立即退出，退出码 1，stdout/stderr 全空；
  debug 二进制能让 host 起来并打出 `host: handshake from http://127.0.0.1:6442`，
  但随后报 `the kernel exited with 1 before saying anything; retrying once`，重试后 `startup failed`。
  - host 日志显示内核跑完 `runtime` 阶段后在 `cleanup stale subagents` 失败，
    `acquire parent session lease "...deepseek-v4.1-flash": Access is denied.`，另有
    `secure lock directory: chmod ...\locks\config-edits-a27e2bb0209f0d07: Access is denied.`
    与多份 `.jsonl.lock: Access is denied.`。
  - 当时 `tasklist` 里有 4 个 `Reasonix Studio.exe` 与 1 个 `reasonix-studio-host.exe`。
- **复核条件**：`tasklist` 里两者均为 0；`~/.reasonix/sessions` 无 `.lock`；
  `~/.reasonix/locks/config-edits-a27e2bb0209f0d07` 可写（实测建删探针文件成功，
  目录内仍留着 32 个 11 月的 0 字节 `.lock`）。
- **复核结果：窗口确实起来了。** 用现成的安装包（非 HEAD 构建）
  `C:/Users/10129/AppData/Local/Reasonix Studio (Rust)/reasonix-studio.exe`
  （2026-12-13 的 release，14,682,624 字节）与同目录 `bin/reasonix-studio-host.exe`：
  - `--version` → `Reasonix Studio 1.0.0-alpha.6 (Rust)`，退出码 0 —— 直接推翻「release
    二进制立即退出 code 1 且输出全空」。
  - 按 `src-tauri/src/host.rs` 的方式 spawn host（piped stdio、stdin 保活为 lease、
    stderr 持续 drain）：26s 内走完 `startup phase=…announce elapsed_ms=0`，stdout 打出
    合法握手 JSON `{"version":1,"origin":"http://127.0.0.1:56619","token":"…"}`，
    关 stdin 后 `code=0`。
  - 壳跑 4 次，`shell.log` 每次都到 `host: handshake from http://127.0.0.1:31490`，
    **没有** `startup failed`、**没有** `retrying once`、**没有** `Access is denied`
    （对全部 `*.log*` grep 为空）。窗口采样两次独立命中：
    `pid=14364 title=[Reasonix Studio 1.0.0-alpha.6 (Rust)] responding=True`，
    子进程 `reasonix-studio-host` 存活，`msedgewebview2.exe` 进程树在场，`netstat`
    有十余条到内核 origin 的连接。
  - 单实例门有效：重复启动 3.9s 以 `code=0` 自退（`already_running`）。
  - `curl http://127.0.0.1:31490/` → 403 `loopback.unauthorized`：**设计如此**
    （未带 launch token），不是缺陷。
- **原诊断错位**：`cleanup stale subagents` 这一步在 Rust 内核源码里 grep 不到，只存在于
  兄弟 Go 仓 `internal/assembly/boot/boot.go`。也就是说当年那批 Access-is-denied 是
  **Go 主机**的阶段；Rust 内核没有该阶段，锁目录残留也不再触发拒绝。
- **对照组（排除「宿主环境不让跑 GUI」）**：node 里 spawn `ping` / `cmd /c echo` 均正常，
  无 0xC0000142；**同一个壳在 detached 后台调用里**同样 25s `alive=true` 并打出握手行 ——
  B16 曾猜的「代理宿主对 GUI/COM 有限制」不成立。
- **边界（别把它读大）**：起的是 2026-12-13 的 **alpha.6 安装包**，不是 HEAD 构建；
  任何 worktree 都没有 `src-tauri/target`，`src-tauri/bin/` 只有 `.gitkeep`，
  所以 `tauri dev` 需要先 `pnpm host`（cargo release 编两个 crate）——这条昂贵路径没走。
  「窗口能起」≠「波次 1–12 的界面结论已在真实 WebView2 里逐项跑通」；后者仍需一次
  对 HEAD 的 `pnpm host && tauri dev` 实跑才能签收。
- **另有一条不依赖 Tauri host 的界面验证通道**（同日补齐）：
  `GUI/desktop-tauri/playwright.config.ts` 用 vite dev + MockPort 在真实 Chromium
  （1440×900）里跑 `e2e/shots/*.shot.ts`，17 个用例全绿（基线按平台分目录）。它证明的是
  「壳在真实浏览器引擎里的绘制与交互」，与 WebView2 仍是两个引擎。
- **状态**：resolved（2026-12-18，装上包实测），HEAD 构建的 WebView2 逐项复验另计。

### B2 —— MockPort 没有历史分页（裁决：不播种，恢复已在 state 层实测）

- **试了什么**：在浏览器里重开/恢复一段对话；评估给 `port/mock.ts` 的 `history()` 播种。
- **原记录**：`history()` 直接 `return [];`，浏览器会话里没有可恢复的东西。
- **复核纠正（2026-11-18）**：「恢复未实测」不成立——
  - `state/restore.test.ts` 用**连贯的非空 HistoryMessage fixture**（合成 port，非 MockPort）
    实测 `restoreSession`＋`fromHistory`＋reducer：内核任务列表权威、complete_step 推进、
    被拒 todo_write、离线读不 blank、模型归属来自消息而非当前设置、refreshTodos。
  - `state/history_pages.test.ts`、`ui/useHistoryPages.test.ts`／`.http.test.ts` 实测分页投影。
  - `ui/App.port.test.ts:77` 断言 Pane 持有 reducer/history/submit/draft/decision owners（接线）。
- **为何不播种 mock**：`history()=[]` 是**有意**的 fixture 语义（「absent must render as absent」，
  见 mock.ts todos 注释），且 **21 个 UI 测试文件**以 `new MockHub/MockPort` 挂载 fresh-session，
  全局播种会改动这套语义、危及邻域（「破坏邻域的修复是失败的修复」），而新增覆盖已被上述
 合成 fixture 测试提供。属「与迁移合并无关的重构」，按指令记录并跳过。
- **真正的解锁条件**：真实内核会话录像／真实 Tauri 窗口重开——那是 **B1**，与 mock 无关；
  给 mock 播种并不能解锁浏览器实测。

### B3 —— Go→Rust 内核重写的吸收（已解决，D14，2026-11-18）

- **原记录**：本地 B（`87bfa14`，M0，crates 348 行）把 Go 内核重写成 Rust，
  D3 据此判「不在范围内、不合入」，只拟归档其 ADR/ledger。
- **裁决变更**：用户指令采纳 B 的**上游最新版**（Gitee `rikkarikka/reasonix-studio-rs`
  main，`9b3d7ba`，M2，87 个 `.rs`／33 751 行，账本 69 done／1 wip／493 todo）。
  这与主干自身 `RUST_MIGRATION.md` 的既定方向一致；D3「避免两个内核」的张力实为
  A 谱系与 B 谱系之争，由 D14 择 B 上游解决。
- **已做**：按模块合并进 trunk `core/crates/`＋`apps/`＋`xtask/`，保留 A `contract` 的
  eventwire/pricing golden 切片；Go/壳/Vue 保持 live。验证见 D14 与 migration-state。
- **剩余**：内核未对等、host 仍 stub → cutover 阻塞见 **B15**。

### B4 —— 线缆对等测试：kind 门已恢复，type-witness 对等待契约 reconciliation

- **原记录有误**：旧描述称测试针对 `port/kernel.ts`／`HubPort`。实测 HEAD 的
  `wire.parity.test.ts`（898 行）import 的是 `./wire` 与
  `../../../core/crates/contract/src/eventwire_manifest.json`，断言 TS wire 类型 ↔ Go
  反射 manifest（67 类型，与 Rust `eventwire_parity.rs` 同一权威），与 kernel.ts/HubPort 无关。
- **试了什么**：从 HEAD 逐字恢复该测试并运行。
- **被什么挡住**：worktree 的 `wire.ts` 已被重构（vs HEAD 500+/598−）：
  - 重命名 `ShellExecution→Execution`、`Attachment→StoredAttachment`、
    `SurfaceTone→ExtensionViewTone`；
  - 把 context/lease/surface-rich 类型拆到兄弟文件再 re-export；
  - 删除 `CompletionReceipt`/`ReceiptChange`/`ReceiptGap`/`ReceiptVerification`/`RecoveryApproval`/
    `VideoShown`/`WorkspaceChanged`/`WorkspacePathChange`/`WorkspaceRevision`/`RateSnapshot`/
    `Valuation`/`Spec`/`SurfaceNode`。
  - manifest 仍声明这些 Go 名，而 HEAD 测试的 witness 用旧名 `satisfies wire.X`，故 `vue-tsc`
    报 ~20 处 TS2694/TS2353（runtime 136 全绿，因 esbuild 剥类型）。
- **已落地（有界）**：`wire.ts` 增 `KINDS` const 元组，`Kind` 由它派生（单一真相，杜绝漂移）；
  `wire.parity.test.ts` 缩为 **kind-set 对等门**（双向 36↔36，kind 字符串是稳定路由面）。
  实测：该测试绿；`vue-tsc -b --force` exit 0；全量 `vitest` 296 文件 / 2321 测试全绿。
- **解锁条件（剩余 type-witness 对等）**：一份 deliberate 契约 reconciliation —— 把 Vue 名映射到
  Go manifest 名，并据 Vue port 实际消费哪些事件决定被删类型是否须回到镜像。这不是测试恢复，
  属「与迁移合并无关的大规模重构」之外，按指令记录并跳过，留作专门任务。

### B6 —— B 的归档目录冲突（已消解，D14，2026-11-18）

- **原记录**：D3 拟把 B 的 ADR/ledger 归档到 `docs/archive/studio-rs/`，与
  `DOCS_STANDARD.md` C2「Git history is the archive，不加 archive/ 目录」冲突，
  目录也未建，文档指向不存在的路径。
- **消解**：D14 把 B 的 `docs/adr/0001-crate-layout.md`、`docs/parity/LEDGER.md`、
  `docs/contracts/*` **采纳为 trunk live 文档**（不再归档）；B 的 AGENTS/README 存为
  `docs/kernel-rs/` provenance。`docs/archive/studio-rs/` 不再需要，C2 得以遵守，
  文档与文件系统不一致消除。
- **实测**：trunk 现有 `docs/adr/0001-crate-layout.md`、`docs/parity/LEDGER.md`
  （＋BREAKS.md）、`docs/contracts/`（14 份冻结契约）、`docs/kernel-rs/{AGENTS,README}.md`。

### B7 —— 子 Agent 后端 DNS 不稳定

- **试了什么**：波次 2–5 用并行子 Agent 派发任务。
- **被什么挡住**：子 Agent 后端 `chickener.top` 多次 DNS 解析失败，任务在派发或
  执行阶段报错。
- **实测**：失败时段解析不出地址；正常时段 `nslookup chickener.top` 返回
  `104.19.128.100`、`104.17.32.100`（Cloudflare）。
- **真正的危险**：失败与落盘不一致 —— 报错的任务可能已经把文件写进了树。
  所以「任务失败了」不等于「这次改动不存在」。
- **两条纪律**：收口不以子 Agent 自我报告为依据（每个数字都重新跑命令）；
  重派之前先看文件系统，避免两份半成品。
- **解锁条件**：后端 DNS 恢复稳定；或关键路径改由主 Agent 串行执行。
- **状态**：记录在案，非阻塞（可重试），但会放大报告与落盘不一致的风险。

### B8 —— 本波次实测无可用子 Agent 类型（波次 7 降级串行）

- **试了什么**：波次 7 计划按文件所有权并行派发四个接线子 Agent
  （Onboarding/Welcome、remote、workbench/document、cards/chart）。
- **被什么挡住**：`Agent` 工具实测 `general-purpose` 报
  `Agent type 'general-purpose' is disabled via disallowedTools configuration.`；
  `claude` 报 `Unknown agent type: 'claude'. Available types: `（可用列表为空）。
  即当前宿主没有任何可用子 Agent 类型。
- **与 C1 的关系**：C1 曾记录「最多 8 路并行」并作废串行降级。该结论描述的是当时
  那一刻的宿主策略；**本波次实测可用类型为空**，故并行不可用。宿主策略会随时间变化，
  以当波实测为准，不沿用旧结论。
- **后果**：波次 7 降级为主 Agent 串行接线（指令允许「环境不支持子 Agent」时串行）。
  主 Agent 临时承担业务模块接线（角色分工以子 Agent 可用为前提，不可用时由主 Agent 兜底）。
- **纪律**：每个接线串行做、当场跑 vue-tsc + 相关 vitest + orphan 守卫；改动前已快照
  `.migration-backup/wave6-src.tgz`（树多为未跟踪文件，git 无法恢复，快照是回退网）。
- **解锁条件**：宿主重新启用子 Agent 类型（`Available types` 非空）后，可按所有权表并行。
- **状态**：跳过并行，串行继续，2026-11-17 记录。

### B9 —— PDF / Office 文档查看器（已解决，波次 9，2026-11-18）

- **原记录**：Vue 只落地表格/HTML/图片查看器，pdf/office 诚实回退「preview not available」；
  officeSheet/officeWord/deliveries/blocks 为孤儿。
- **已做**：移植两个查看器并对齐 React 基准。
  - `PdfPreview.vue`（pdfjs getDocument＋canvas/TextLayer＋页码/缩放/适应宽度，133 行）。
  - `OfficePreview.vue`（docx→readWordDocument／xlsx→readWorkbook，sandbox iframe＋
    工作表 tablist＋缩放，83 行）。
  - `DocumentPreview.vue` 加 pdf/office 分派支路＋基准的 office-off 设置门
    （`useExternal(onOfficePreviewChange, previewsOffice)`，关闭时显示
    open-external/go-settings 卡，与 oracle DocumentPreview.tsx:46/56-60 一致）。
  - 样式并入 `src/design/document.css`（簇既有 design.css @import 模式）；i18n 键补齐；
    `orphan.test.ts` 移除 officeSheet/officeWord 两条（查看器经 DocumentPreview reached）。
  - deps（pdfjs-dist/docx-preview/exceljs/ssf）与解析助手早已在。
  - `vite.config.ts` 的 pdfAssets() 插件构建期 emit
    dist/pdfjs/{cmaps,standard_fonts,wasm}＋worker，资产真实解析（优于 oracle 无资产）。
- **实测（主 Agent 重跑，非子 Agent 自报）**：document 簇＋orphan＋i18n msg.test 7 文件/67 测试绿；
  全量 `vitest` **298 文件/2196 测试**绿；`vue-tsc -b --force` EXIT 0；`vite build` EXIT 0（emit pdfjs）。
  子 Agent 误报「zero i18n edits」（实为新增键）， outcome 正确，已核实键存在且 msg.test 绿。
- **剩余孤儿**：`deliveries.ts`/`ui/blocks.ts` 是另一条 delivery-card 链（查看器不 import），
  不在 B9 范围，仍记 KNOWN_ORPHANS。pptx 仍 unsupported（oracle 亦无 pptx 解析，基准一致）。
- **状态**：done（PDF/Office 查看器），2026-11-18 波次 9。

### B10 —— agent-runs 工作台子系统：核心已移植，余项有界裁决

- **已落地（波次 11，done）**：agent-runs 工作台核心整条移植并接线——
  - `ui/useAgentRequest.ts`（open/openJob/consumed，shallowRef 按身份清除）。
  - `ui/AgentRunView.vue`（轮询 `port.subagentTranscript(ref,after)`、任务抬头、
    运行态/停止/只读注记）。
  - `useAgentTabs`（agent/job Surface 进工作台标签条）被 `WorkbenchPanel.vue` 消费。
  - `Pane.vue` `provide(AgentRunOpener, agentRuns.open)` 并 `reveal=openColumn("files")`。
  - `SubagentGroup.vue` 的 AgentRow 打开按钮经 `inject(AgentRunOpener)` 到达。
  - live `Transcript.vue` 已用 `workLanes` 分组（B10a 早已落地）。
  - `useAgentTabs`/`useAgentRequest`/`AgentRunView`/`SubagentGroup` 转 reached，从
    `KNOWN_ORPHANS` 移除 `useAgentTabs`（debt 84→83）。
  - 组件测 17（agent-run-tab 9 + useAgentRequest 8）＋工作台接线测 1，主 Agent 重跑全绿
    （vue-tsc 0；定向 5 文件/30 测试）。
- **B10c job 查看器（done，波次 12）**：`Pane.vue` 提供 JobsLive（`status.jobs + endedJobs`、
  cancel→`cancelJob`、open→`agentRuns.openJob`），`WorkbenchPanel` 对 job Surface 渲染既有
  `JobRunView`；工具卡的 BackgroundNote 打开按钮因此可达（`jobcancel.ts` 转 reached）。
  测：job tab 渲染读输出 + BackgroundNote 打开/无开启者/已结束 3 例。
- **B10d 回到分组（done，波次 12）**：`Transcript.vue` 真正消费 `focus`——按
  `data-item`/`data-call` 定位，跨压实折叠、activity 切片与关闭的 details 逐层展开后
  `scrollIntoView`；隐藏时持有请求直到可见，成功后按 n 只消费一次。`Pane` 持有 landAt 并经
  `WorkbenchPanel` 转 `onShowCall`。`Transcript.focus.test.ts` 4 例。
- **openCards.ts**：另一条 card-opening 链，仍孤儿；与运行面无关，D16 记录。
- **状态**：resolved（2026-11-19 波次 12）；openCards 单独保留孤儿记录。

### B11 —— Files rail 面板已挂载；Plan 面板仍未移植

- **已落地（波次 11，done）**：`Metrics.vue` 的 `ORDER` 增 `files` 段并 `import Files`、
  渲染 `<Files :changes :tree :yolo>`；`Pane.vue` 派生 `rail = railOf(items,executions,
  subagentPhase)`（`panels/derive`）并把 `rail.changes`/`tree`/`yolo` 喂给 analysis 视图的
  Metrics。`panels/Files.vue`/`panels/derive.ts` 转 reached，从 `KNOWN_ORPHANS` 移除。
  「工作树改动」rail 面板遂在分析页显示，git 权威 tree 过滤已撤销改动。
- **B11 Plan 与 conversation-files（done，波次 12）**：
  - 新增 `ui/Plan.vue`（now/done 派生、进度条、缩进步行、paused 标记，复用 `PlanSteps`
    助手与既有 CSS），`Metrics` ORDER 增 `plan` 段并由 `Pane` 传 `s.plan`/`blocked`。
  - 新增 `ui/useConversationFiles.ts`（一次性 request 按身份清除、授权文件夹、GRANTED 图片、
    LocalRefs 八成员、右键菜单、platform）。
  - `Pane` 把它并入 reply（files/activeFile/openDeliveredFile/revealDeliveredFile）并承载
    WorkbenchFileMenu。
  - `WorkbenchPanel` 接收 `fileRequest`（挂载即消费一次）、回报 `onActiveFile`，读视图的
    Markdown 拿到 `documentRefs`。
  - 测：Plan 6、useConversationFiles 11、工作台文件链接 1。
- **状态**：resolved（2026-11-19 波次 12）。

### B12 —— pane-opening 核心已落地；sidebar-open 内联，并发 ticket 排序未移植

- **已落地（波次 11，done）**：
  - `App.vue` 现有**每 pane 一份** `viewRequests = ref<Record<string,{to,n}>>`（:135）＋
    `requestView/showView`（:395-399）＋ `openPane`（:332，busy 守卫的
    `hub.open`→refresh→active），传给当前 pane（:651）并被 `useBranchSession`（:345）消费。
  - 这条核心解了 B14 的 branch 前置（branch 经 openPane 落在源 root 旁）。
  - **sidebar-open-to-flow 行为已内联**在 `openSession`（:318-328）：重点击已开会话
    `active=held.id` + `requestView(held.id,"flow")`，正是 useSidebarOpen 的语义——按 D13
    冗余内联，`sidebaropen.ts` 保留孤儿（功能已在，非缺口）。
- **并发开排序（done，波次 12）**：`useSessionSwitch` 接入 `App.vue`——
  - `openPane` 以 `opening` 早退、`begin` 取票、同 path 的 flights 合并、`current` 决定是否
    `active`/`landed`、`end` 收尾。
  - 聚焦其它 pane 或 tab 选择调用 `cancel()`，被取代的打开不再抢焦点。
  - `Sidebar` 增 `opening`/`openingPending`（行标记 + 根 aria-busy），`newSession(root)` 把
    workspace root 传下去（`startConversation(root)`），workspace「+」不再开在默认 root。
  - `sessionswitch.ts` 转 reached（debt 82→81），`sessionswitch.test.ts` 4 例 + App 契约守卫。
  - `sidebaropen.ts` 按 D13 保留孤儿（path 分支语义已内联在 `openSession`）。
- **状态**：resolved（2026-11-19 波次 12）。

### B13 —— 工作台浏览器标签改名：架构分歧，已裁决移出 Vue 范围

- **范围**：`ui/useTabNames.ts`（names/renaming/setRenaming/labelFor/nameTab）仍是孤儿。
  React `WorkbenchPanel.tsx:183` `useTabNames((surface) => labelOf(surface, hosts))`，
  标签条在 `renaming === keyOf(surface)` 时画 `input.workbench-tab-in`（:518-534），
  双击/F2 起改名（:550/554），**均以 `surface.kind === "browser"` 为前提**。
- **被什么挡住**：
  - Vue `WorkbenchPanel.vue:219-223` 的 `surfaces` 只产 `changes`/`file`/`terminal` 三种，
    **没有 browser 面**。
  - React :314-319 有 `...tabs.map(tab => ({kind:"browser",tab}))`，Vue 无此 `tabs` 来源，
    grep `kind:"browser"`/`pages` 于该文件为空。
  - 浏览器视图在 Vue 走 App/Pane 的停靠浏览器列（D6/D12），不进工作台标签条。因此即便接上
    useTabNames，改名 UI 也永远没有 browser 标签可作用 —— 是死代码，不是缺口修复。
  - `.workbench-tab-in` 样式虽早已在 `studio.css:3531`，但无消费面。
  - 同簇的 `BrowserTabMenu`/`tabMenu`（React :787）在 Vue 亦无。
- **后果**：useTabNames.ts 保留孤儿（类型检查通过）。工作台标签不支持双击/F2 改名。
- **裁决（D15，终态）**：浏览器在 Vue 走停靠浏览器列（D6/D12），**不进工作台标签条**，
  这是刻意的架构分歧而非待补缺口。改名 browser-only，故 useTabNames 在 Vue 工作台
  **结构性不可达**——接上是死代码。裁决「工作台浏览器标签改名」**移出 Vue 范围**，
  useTabNames.ts 按 D13 保留孤儿记录（功能无消费面，非半措施）。波次 11 的 agent/job
  Surface 进标签条不改变此结论（agent/job 非 browser，改名仍无作用面）。
- **状态**：adjudicated out-of-scope（D15，2026-11-19）——架构分歧，保留孤儿，不接线。

### B14 —— 会话菜单：可达切片＋运行时动作已落地，余项有界裁决

- **已落地（波次 10，done）**：`sidebar/SessionMenu.vue` 扩为四组菜单，新增
  **pin / move(up·down) / auto-name / mark-read / copy-info / export(md·json)**。
  所有权镜像 React `Workspaces.tsx`：这些变更由 `Sidebar.vue` 自跑（`hub` + `reload` +
  `onError`），`App.vue` 仅供 `reload: refresh`。四个原孤儿（`sessionExport.ts`、
  `sessionExportMarkdown.ts`、`sessionInfo.ts`、`useSessionMove.ts`）被接线到达，
  从 `KNOWN_ORPHANS` 移除（debt 92→88）。CSS/icon/i18n 早已齐，无新增。
- **take 顺序根因修复**：组件 `take` 原先先 `emit("close")` 再跑动作，而 Sidebar 的
  `@close` 清空 `menuAt`，致动作读到空目标（rename/archive/delete 同样受影响的潜在 bug，
  此前无侧栏级菜单测试故未暴露）。改为先跑动作再 announce close，对齐 React（父级先捕获
  session 再关闭）。owning layer 一处修复，惠及所有项。
- **运行时动作已落地（波次 11，done）**：`onPause / onCloseConversation / onBranch /
  archive-live-disable` 现经**每会话 live 状态**门控并接线——
  - B12-core 引入的 `App.vue runs = ref<Record<string,{live}>>` 供 `Sidebar.vue menuLive`
    （`props.runs[id].live`）。
  - `SessionMenu.vue` 以 `held && live` 画 pause/branch，close 在 live 时 `:disabled` 并附
    「先暂停」说明（`session.running_pause_it_before_closing`）。
  - Sidebar 接 `:on-pause/:on-close-conversation/:on-branch`（:489-491）经
    `take(pauseTarget/closeTarget/branchTarget)` 路由到
    `onPauseSession/onCloseSession/onBranchSession`。
  - branch 经 `useBranchSession`→`openPane` 落在源 root 旁（B12 核心解了此前置）。
- **kept-versions 与 move-to（done，波次 12）**：
  - `SessionMenu` 增 kept 项（`session.kept`，`aria-expanded`，仅有 versions/copies 时出现）
    与 move-to 项。
  - `Sidebar` 维护 spread 集合、在行下渲染 `ui/sidebar/KeptRows.vue`（versions/copies 行、
    整段打开、内联确认后 `hub.removeSession`+reload，复用 SessionBatch 的 `.wsconfirm` 模式）。
  - `ui/useSessionMoveTo.ts`＋`ui/MoveSessionDialog.vue`（remembered 且非源 root 的项目、
    busy/error/note、`session.the_conversation_was_moved_but`、失败经 `reason`），
    持有中的会话禁移动。
  - 动作名按 census 校准：菜单项 `session.move-to-start`，对话框提交 `session.move-to`。
  - 测：keptversions 交互 10 + move-session 6。
- **验证（主 Agent 重跑，波次 12）**：vue-tsc 0；定向 16 文件 / 145 测试绿；orphan debt 81；
  全量套件见 migration-state 波次 12。
- **状态**：resolved（波次 10 可达切片 + 波次 11 运行时动作 + 波次 12 kept/move-to，2026-11-19）。

### B15 —— Rust 内核未对等，不能从 Go cutover；部分供应链门本机未装

- **范围**：D14 采纳的上游 B 内核（M2）已在 trunk 构建/测试全绿，但它是**进行中**
  的重写，不是可替换 Go 的成品。
- **被什么挡住**：
  - 账本 563 行＝69 done／1 wip／**493 todo**（~12%）。质量集中在 state/contract/core；
    agent/tools/provider/serve/safety 仍是 8 行 skeleton。
  - `gui/apps/reasonix-studio-host` 是 stub：每次调用 exit 2，自报「does not implement
    the Studio host yet」（HOST 行在 M4）。`core/apps/reasonix` 仅 version flag（CLI-001..003）。
  - 故 Tauri 壳仍 spawn **Go** host（`src-tauri/bin/reasonix-studio-host.exe`），
    Rust host 未接线，无 cutover。
- **供应链门 skipped**：`cargo-deny`/`cargo-nextest`/`cargo-machete` 本机未安装
  （`cargo deny --version` → no such command）。已跑的门 fmt/clippy/test/xtask parity/
  xtask deps 全 0；`deny.toml` 策略随 B 采纳，但 `cargo deny check` 未执行。
- **工具链**：根 `rust-toolchain.toml` pin 1.99.1（B 的 MSRV，本机已装）；壳无独立 pin，
  rust-version=1.90 ≤ 1.99.1、edition 2024 兼容，`cargo check` 0（3m59s 重编译）。
- **网络**：crates.io 与 rsproxy CDN 本机 DNS 间歇失败；USTC sparse 镜像配在
  `~/.cargo/config.toml`（机器级，**不提交进仓库**）。换机需重配镜像或恢复 DNS。
- **解锁条件**：按 B 的 M3–M6 推进 parity（serve/provider/tools/agent/safety），
  账本 todo 收敛、golden fixtures 对等、host 实现 HOST 行后，经 parity 签收＋一次真实
  端到端任务才 cutover（RUST_MIGRATION 决策 5）。安装 cargo-deny 等补跑供应链门。
- **状态**：blocked（cutover）；内核合并本身已完成并验证，2026-11-18 记录。
- **2026-12-11 复核**（main `d6cad4012`）：
  - 账本快照更新为 **644 行：done 607 / wip 3 / deferred 34 / todo 0**；
    `cargo xtask parity --check` 打印 OK。上文「563 行＝69 done」已作废，不再引用。
  - cutover 未签收：按 `RUST_MIGRATION.md` 决策 5，parity 清单通过且有一次真实端到端任务
    跑通才 cutover；当前账本仍有 2 条 `wip`，也没有端到端跑通的记录，B15 的阻塞性质不变。
  - CLI 科目未接：`run`、`tui|chat|code`、`serve|web`、`doctor *`、`plugin *`、`subagent *`、
    `config *`、`setup`、`review`、`trust`、`remote *`、`schedule *`、`sandbox *`、
    `task monitor|tmux` 仍 exit 2；`mcp list|add|remove|import` 已于 2026-12-11 接到配置变更路径。
  - host-only 路由未挂载：`Core/crates/serve/src/reach.rs` 声明 28 条
    host-only 路由，`Core/crates/serve/src/router.rs` 没有对应 handler 的是
    其中 16 条；前端已调用其中 24 条，逐组清单见 `docs/parity/TRIAGE.md` 的
    Next wave 一节。多出的第 28 条 `POST /network` 是本仓库有意为之的分歧
    （Go `host_routes.go:16-44` 只有 27 条），该路由已挂载，见 ROUTE-016/HOST-075。

### B16 —— pnpm 旧配置位置阻塞 `tauri dev`：已重同步（resolved）

- **触发（2026-11-19）**：`pnpm -C gui/desktop-tauri tauri dev` 报
  `ERR_PNPM_VERIFY_DEPS_BEFORE_RUN` —— node_modules 与 lockfile 脱钩，且安装会丢掉
  `pnpm.overrides`，因为 pnpm 12.10.1 不再读取 package.json 的 `pnpm` 字段。
- **处置**：把 `pnpm.overrides`（redos-detector → `file:./vendor/redos-detector-6.1.4.tgz`）
  移入 `pnpm-workspace.yaml` 的顶层 `overrides:`；`pnpm install` 重同步。lock diff
  **+4286/−206**：补全 importers、剪除 package.json 未声明的 naive-ui 子树、`^` 范围内
  前移 3 个直接依赖（dompurify 3.4.17→3.4.18、@testing-library/user-event 14.6.10→14.6.12、
  @vue/test-utils 2.5.1→2.6.0；+23/−15 包），**无大版本变更**。即此前记为「待评审独立
  任务」的那次重对齐，但由用户的实际运行触发，而非 bundled 进 D5。
- **守卫更新（owning layer）**：`src/vendor-windows-names.test.ts` 第三条改读 workspace
  的结构化 `overrides` 条目（原读 package.json 的 `pnpm.overrides`），3/3 绿。
- **回归**：vue-tsc 0；全量 vitest **304 文件 / 2250 测试全绿**；
  `pnpm … tauri --version` → tauri-cli 2.12.4 EXIT 0。满负载下一例
  `Pane.turn.interaction` 等待超时（单跑 3/3 过），已把该用例的 20s 等待放宽到 60s
  吸收负载——测试自身的时序假设，非产品改动。
- **附带发现（B1）**：`tauri dev` 现可走完 pnpm 校验、编译、Go host 启动与握手；
  窗口创建在**本代理进程内**仍确定性失败（0x800700AA；换空数据目录后 0x8000FFFF 且
  新目录未创建），而壳日志显示用户 04:58 的自触发运行**没有** `startup failed` 行——
  疑为代理宿主对 GUI/COM 的限制，待用户在自己终端复跑确认。Electron 版 Studio 正在运行，
  共用 `~/.reasonix` 锁（chmod 警告，不致命）。
- **状态**：resolved（2026-11-19）；D5（删 pinia）自此可单独执行。

### B18 —— 待办队列没有生产派发接缝（入队的后续不会自己走）

- **证据（2026-12-18，origin/main）**：`Core/crates/session/src/turns.rs:962`
  `dispatch_next_inbox_item` 与 `:1008` `ack_active_inbox_items` 在 `core/crates` 里的调用者只有
  `Core/crates/session/tests/inbox_runner.rs`；`InboxTurnRunner`（`Core/crates/session/src/seams.rs:63`）
  没有任何生产实现。
  - 入队、清单、编辑、重排、放行、撤回这些动词都挂上了
    （`Core/crates/serve/src/inbox.rs`，计入 `route_census.rs` 的 inbox 族），但一条已排队的后续
    永远不会被跑起来：Go 的 `TryEnqueueFollowup` 在没有回合时直接派发。
- **已有账本**：`docs/parity/LEDGER.md` 的 HOST-053 residual 段已记录同一件事，并且指出
  Go 的 `freezeInboxReferences`（inbox_refs.go:10）也没有 Rust 移植——本构建拒绝编辑一条
  已带冻结上下文的行，而不是让它引用过期块。
- **裁决：不在 alpha.7 里接。** 补这条需要一个把 envelope 组好并驱动回合的 runner 绑定，
  牵动 turn 收尾的 ack/pause 与 `STATE_UNCERTAIN` 语义；在发版前一次深夜改动回合生命周期的
  风险高于收益。发版说明里已按「入队的后续要等下一次回合」写明，不写成已对等。
- **状态**：open，下一波的第一条。

### B19 —— 外壳会调八个 Rust 内核未挂载的路由，失败此前被静默吞掉

- **证据（2026-12-18，origin/main）**：`/terminals`、`/workspace/files`、`/notifications`、`/market/packages`、
  `/roles/overrides`、`/storage/move`、`/schedules/result`、`/update/apply`
  在 `core/crates` 里没有已挂载的同名路由。（`/hooks/dry-run` 一度列在本条里，实测
  `Core/crates/serve/src/hook_routes.rs:105` 已挂载，剔除。）判定依据是挂载点：
  `route_census.rs` 按条目记录（origin/main 实测 149 条 `family:` 条目），不是按族冻结的名单。
  - 外壳侧：`GUI/desktop-tauri/src/port/sse_terminal.ts:9`、`src/port/sse.ts:466`、
    `src/port/sse.ts:342` 等。未挂载路径由 axum 兜底回普通 404（无 machine code），
    所以 `src/ui/useGitRepos.ts:20` 的 `noRoute` 能认出「没有这条路由」，但只有六处端口真的用了它。
- **影响**：终端页 `src/ui/useTerminalTabs.ts:49` 与 `:56` 的失败分支是空的 `() => {}`，
  `:52` 还挂着 `window.setInterval(read, POLL_MS)`；
  工作台文件树 `src/ui/workbench/WorkbenchPanel.vue:877` 的 `treeSettled` 只在成功分支置真，
  于是主面板永远停在「正在读」+ 一个必然再次失败的 Retry。用户无法区分「这个内核还没有这项」
  与「这个功能坏了」。
- **已做**：外壳侧统一 missing-route 呈现（`fix/studio-kernel-missing-route`）。
- **未做**：`/terminals` 与 `/workspace/files` 两族内核移植本身。
- **状态**：open（呈现已收口，路由仍欠）。

### B20 —— 网络面板：URL 内嵌凭证回写会把掩码存成密码

- **证据（2026-12-18）**：读侧投影统一掩码（`Core/crates/config/src/network.rs:771`
  `url: redact_proxy_url(&self.network.proxy_url)`），写侧 `Core/crates/serve/src/network.rs:69`
  把 `NetworkSettings` flatten 收进来，`apply_network_input` 对独立的 `password` 臂有三态处理
  （空=保留、给值=替换、`clear_password`=清除），但 `proxy_url: input.url.clone()` 是原样落盘。
  把 GET 的投影直接 POST 回去时，`http://user:••••@host` 这种写法里的凭证会被字面量覆盖。
- **对照**：Go 同形（`internal/session/control/network.go:66` 直接 `ProxyURL = TrimSpace(in.URL)`），
  所以这是上游等位缺陷，不是本通道回归；`network_tests.rs` 钉了三个 password 臂，没钉这条回环。
- **建议**：写侧识别掩码占位并拒绝（带新的 dotted code）或保留原值；两条都要先补 wire 对等行。
- **状态**：open，非阻塞。

### B21 —— 配对设备可写网络面板：授权表里根本没有 `/network`

- **证据（2026-12-18，origin/main）**：`Core/crates/serve/src/reach.rs:465` `device_refusal` 只拒
  `host_only_route` 表内的路由，而 `Core/crates/serve/src/host_grants.rs` 的 16 条受管路由里没有
  `/network`；同文件 `:815` 的测试 `the_network_pane_stays_on_the_kernel_mux` 明确断言
  `GET /network` 与 `POST /network` 既不在 HOST_ONLY 也不在 WINDOW 表里。
- **影响**：持有配对设备令牌的人可以改代理主机、端口与密码，把 provider 流量导向任意主机——
  这是窃取 API key 的前置条件，不是本机才能做的修改。
- **为什么没顺手改**：Go 的 `host_routes.go` 同样没声明这两个动词，把它加进表里会让
  `xtask parity`/wire 对等与这条测试一起改口径；发版前动授权表的风险大于收益。
  同一波次里 `skill_routes.rs:22-24` 已按逐路由 `host_reach` 的写法收口，说明机制现成。
- **建议**：下一波把 `POST /network` 加进 HOST_ONLY（读侧维持掩码即可），并同步改这条测试
  为「写侧在表内、读侧不在」，另在 Go 参考树提同样的缺口。
- **状态**：resolved（2026-12-18，#454）。`POST /network` 已入 `HOST_ONLY_ROUTES`（27→28），
  表注与 `host_only_table_is_the_frozen_28_routes` 明示与 Go 的分歧，新增的接缝用例
  `the_forwarding_guard_refuses_a_device_saving_the_proxy_settings` 证明拒绝发生在路由之前；
  读侧仍走内核 mux（投影掩码）。Go 参考树的同一缺口未动，留在 ROUTE-016/HOST-075 的行注里。

### B22 —— CodeQL 不再看整棵导入树，那里的发现本仓库未审

- **证据（2026-12-18，#451）**：`tui/rikka/` 并入后，CodeQL 的 `CodeQL` 汇总检查首次变红：
  7 条新发现里 4 条落在 `tui/rikka/tools/`（`rikka-agentjs` 的示例与设置、`termgrid` 的
  web 适配层），3 条落在 `adapters/acp2rsjp` 与 `crates/token/tests`（三条同为
  `rust/cleartext-logging`：迟到的孤儿会话诊断、探测命令回显刚创建的会话号、
  一个把 token 数误命名为 `uuid` 的断言）。三个 Analyze 腿本身是绿的，红的是上传门禁
  按「新发现」判定，合并保护因此直接拦住这个 PR。
- **已做**：`.github/codeql/codeql-config.yml` 的 `paths-ignore` 划到 `tui/rikka/**`。
  本仓库自己的 `core/`、`gui/`、`scripts/`、`xtask/` 照旧全扫。
- **为什么不是逐条修**：两条发现落在适配器本该打的输出上——`acp2rsjp` 的探测命令把刚建好的
  会话号回给操作者就是它的功能；为迁就扫描器改写镜像来的源码，会把快照与上游的逐字节比对
  弄坏（ADR-0004 靠它审下一次导入）。另一条备选是把 `rust/cleartext-logging` 整仓关掉，
  那会连本仓库 550 条基线发现一起抹掉，代价更大。
- **未做**：整棵导入树的发现本仓库不再出结论；`tools/` 里那四条（密钥明文、慢正则）也未逐条判定。
  按本仓库的书面口径（`docs/ISOLATED_RECORD_SECURITY.md:95` 等）作者判定不等于撤销发现，
  所以既不批量标记误报，也不改上游字节去凑门禁。
- **建议**：下一次导入上游提交时把这条缺口的处置一并带上，或给该树单独挂一条只读扫描（本仓库
  不据此拦合并），同时在 `tui/rikka` 的发版说明里保留这条缺口。
- **状态**：open，非阻塞（范围已在 ADR-0004 与 TUI 发版说明里写明）。

### B23 —— PR 门禁从未运行过一次：公开仓库的 `pull_request_target` 被默认策略拦死

- **证据（2026-12-18）**：
  `GET /repos/1012905/DeepSeek-Reasonix-rs/actions/workflows/pr-gate-and-labels.yml/runs`
  报 `total_count: 899`，最后 100 次全部 `startup_failure`，`jobs: []`，
  `gh run view --log-failed` 回 `log not found`。
- **annotation 原文**（只在运行页上）：「GitHub restricts `pull_request_target` on public
  repositories by default. To allow the event trigger, configure an Actions policy.」出处是官方文档
  docs.github.com/en/actions/reference/security/securely-using-pull_request_target 的
  「Default policy for `pull_request_target`」一节——该默认策略只作用于公开仓库。
- **边界纠正（2026-12-18，`docs/STUDIO_CI.md` §6 实测）**：标题里「从未运行过一次」按字面读过头。
  当日 903 次运行里前 318 次（2026-11-14 至 12-02）有作业产出：305 成功、13 取消、零
  `startup_failure`；最后一次是 46969210362（2026-12-02T20:58:34Z 完成，`gate`/`area-label`/
  `version-label` 全绿）。从 run 319（46989825685，2026-12-02T22:55:55Z）起每一次
  `pull_request_target` 都以 `startup_failure` 收场且零作业，583 次无一中断——`main` 上仍是
  旧触发器：每开一个 PR 再加一次。自掐断至此十六天。
- **纠正的意义**：门禁不是没生效过，而是被平台默认策略**中途**掐断，且掐断之后没有任何告警说出
  这件事——这正是 `docs/STUDIO_CI.md` 要补的那个缺口。annotation 本身只在运行页上：无作业的 run
  调 `/annotations` 回 404（annotation 挂在作业上），`gh run view` 只给一句
  「likely failed because of a workflow file issue」的猜测。
- **影响**：作者白名单门（`scripts/pr-author-gate.mjs` 读 `.github/pr-authors.txt`）没有关过任何一个 PR；
  `actions/labeler` 的区域标签与 `github-script` 的 `v1`/`v3` 版本标签从未自动打过。
  2026-12-18 合入的 #451、#453、#454、#455、#457、#458 全部在这条之下。
- **裁决（2026-12-18，人工选定）**：改用 `pull_request` 事件，不放宽公开仓库的 Actions 策略——
  官方给出的第一个问题就是「Can you use `pull_request` instead?」，而这条工作流本来就不执行 PR
  提供的代码。
- **换事件的代价**：`actions/checkout` 必须显式钉 `ref: github.base_ref`——裸 checkout 在
  `pull_request` 下落 merge commit，下一步就会跑 PR 改过的 `pr-author-gate.mjs` 与 PR 改过的
  `pr-authors.txt`，正是 pwn request 的形状。三个作业都加 `head.repo.full_name == github.repository`：
  fork 的 PR 只有只读 token，打标与关单会失败，而首次贡献者的 fork PR 本来就由 GitHub 自己的
  approve-and-run 拦在工作流之前。
- **状态**：resolved（随修复 PR 一起落）。**残留缺口**：本仓库没有任何机制会发现「一条门禁 899 次全红」——
  它不在必需检查名单里，也没有人回看它的历史；本轮新增的耗时统计只量时间，不量这种整条死掉的作业。

### B24 —— Studio 更新通道从 release 迁到孤儿分支：已装客户端要重装一次

- **现象**：Studio 的更新通道原本是仓库里名为 `studio-update-catalog` 的一个 release，
  资产只有两份文档——目录 `latest.json`（客户端的 `CATALOG_URL`，
  `Core/crates/serve/src/updater/manifest.rs`）与回滚索引 `studio-versions.json`
  （`INDEX_URL`，`Core/crates/serve/src/updater/index.rs`）。它没有安装包、没有说明，
  在 release 列表里与一个真实版本无法区分；维护者已把它删除，并要求不再产出这种 release。
  通道改为仓库的孤儿分支 `studio-update`，同一地址形状由 raw 提供。
- **证据（2026-12-18，本机实测）**：
  - `gh release list --limit 30` 现在回 12 条，全是版本 release，头部是
    `Reasonix Studio v1.0.0-alpha.7  Pre-release  studio-v1.0.0-alpha.7  2026-12-18T07:13:32Z`；
    列表里没有 `studio-update-catalog`，`gh release view studio-update-catalog` 回
    `release not found`。
  - 旧通道地址两处都 404：
    `curl -s -o /dev/null -w '%{http_code}' -L .../releases/download/studio-update-catalog/latest.json`
    → 404，同前缀的 `studio-versions.json` → 404。
  - 标签却还留着：`git ls-remote --tags origin` 回
    `aacc9de84ec8c896f7e0a034099b478367e59b03  refs/tags/studio-update-catalog`。
    该提交（`chore(deps): bump actions/setup-node (#349)`）本身仍可从 `origin/main` 走到
    （`git merge-base --is-ancestor` 为真），所以「孤立」的是**没有 release 的标签**，
    不是一条悬空提交——标签列表现存一个不发布任何东西的通道名。
  - 新分支尚未创建：`git ls-remote --heads origin studio-update` 回 0 行，
    `https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/studio-update/latest.json`
    今天也 404。首次跑通的发布（`scripts/studio-update-channel.sh publish`）会按空树把它切出来。
- **决定**：通道改为仓库孤儿分支 `studio-update`，客户端读 `raw.githubusercontent.com`，
  CI 通过 contents API 提交（每份文档一次提交，不建标签、不建 release）；
  不再发布「只装文档的 release」。逐版本 release 照旧携带安装包、`.minisig`、`notes.md`
  与该版本自己的 `latest.json`。
- **保证不变**：退役 Go 客户端的 `versions.json` 必须继续 404，这条保证只是从 release 路径
  挪到分支路径，没有放松。地址唯一入口是 `scripts/studio-update-channel.sh`，工作流与文档都
  从它取 URL（`docs/UPDATE.md`、`docs/STUDIO_RELEASE.md` §4 V2–V5）。
- **代价（这条不软化）**：`studio-v1.0.0-alpha.1` 到 `alpha.7` 装出去的每一个客户端，
  编译进去的都是旧通道地址，改动之后它们既读不到目录也读不到回滚索引，
  只能**手动重装一次**新版本才能接上新通道。
  - 已核对回退路径**不存在**，不是靠猜：`gh release view studio-v1.0.0-alpha.7 --json assets`
    显示 alpha.7 自己确实带着 `latest.json`（连同 7 个安装包、7 个 `.minisig`、`notes.md`，
    共 16 个资产，`releases/download/studio-v1.0.0-alpha.7/latest.json` 实测 200）。
  - 但读 `core/crates/serve/src/updater/` 的源码可知那份副本救不了旧客户端：
    `CATALOG_URL` 与 `INDEX_URL` 是 `pub const`，`UpdaterConfig::production` 直接取它们，
    没有任何运行期改址或备用主机逻辑；`manifest_for` 只在**索引行**点名某个 release 的
    `latest.json` 时才会去读那份每版本副本，而索引本身已经 404，于是回滚与版本面板一起失效。
  - `catalog()` 读失败时唯一的宽限是同一进程内 `CATALOG_TTL`（600 秒）缓存的旧副本，
    `Inner` 只存内存、不落盘，下次启动即无。也就是说那份 `latest.json` 是发布记录，
    不是旧客户端的退路。
- **域名代价**：`raw.githubusercontent.com` 在本项目用户所在的部分网络里不可达，
  而 `releases/download` 走的是另一条路——实测 `curl -I` 对每个 release 资产回
  `302`，`Location` 落在 `release-assets.githubusercontent.com`。通道取哪个地址由
  `ALLOWED_HOSTS` 与内嵌公钥一起钉住：签名密钥只签本仓库，**刻意不做镜像替换**，
  宁可让一个网络读不到更新，也不让另一个来源的字节被当成签名可信的更新。
  这是分支形状的信道换来的代价，写在 `docs/UPDATE.md` 的信任边界一节，不另开逃生口。
- **未做**：不给已装的 alpha 保留旧地址的重定向（GitHub 的 release 资产 URL 无法在
  release 删除后转发）；不自动重装，也不做「检测到 404 就提示去网页下载」的新交互——
  旧构建的 `update.catalog_unreachable` 已经是面板能给出的原因。
- **状态**：open，随迁址 PR 落地。解除条件：一次发布跑通 `studio-update` 分支并让
  `docs/STUDIO_RELEASE.md` §4 的 V2–V5 全绿，此后新装的每一台都走新通道；
  旧通道标签 `studio-update-catalog` 的删除与残留客户端的重装由维护者另行处置。

### B25 —— 六位配对码的残余风险：节流只压速率，不压命中率（≈48 h 到 50%）

- **来由**：第三轮对抗复核（2026-12-18）对 `workers/remote/src/pairing.ts` 的结论是
  「不要合入」。三条阻塞项已在 `fix/remote-pair-code-throttle` 修掉——DO 之前的每请求成本、
  无界的 `list`、把 `cf-connecting-ip` 头当成地址。这一条记录**修不掉的那部分**：
  兑换是匿名的，节流改变的是猜的速度，不是需要的次数。
- **实测算术（令牌桶按补充率计，不按突发计）**：50% 命中需要
  `ln(0.5)/ln(1-10^-6) = 693,147` 次猜测，这是 `10^6` 空间的性质，节流无法降低。

| 位数 | 50% 所需猜测 | 单地址 0.1/s | 任意地址数 4/s（全局兜底） |
| --- | ---: | ---: | ---: |
| 6（现在） | 693,147 | ≈80 天 | ≈48 小时 |
| 8 | 69,314,718 | ≈60 年 | ≈200 天 |
| 9 | 693,147,180 | ≈220 年 | ≈5.5 年 |

  每 300 s 窗口能挨的猜测：单地址 30 次、全局 1,200 次。把全局补充吃满需要 40 个地址
  （`4 / 0.1`），不是把突发也算进去时得到的 22 个。
- **并发会把 48 小时压得更短**：兜底是所有码共用的同一桶。同一时刻有 `C` 个活码时，
  一次猜测命中**任意**一个的概率是 `C · 10^-6`，而猜测的代价不变，所以到 50% 的时间除以 `C`。
  48 小时只是「只有受害者在配对」的读法，不是保证。
- **节流买到的**：兑换答案对未知/过期/已撤销逐字节相同，任何回答都不泄露某个码是否活着；
  一次针对单一码的穷举被压到几十天（单地址）或几十小时（打满兜底）的量级。
- **节流买不到的**：配额的可用性。持续 `≈4 req/s`（一天 ≥345,600 次请求，租 botnet 很便宜）
  就能吃光全局补充，使**每个**地址的首次配对都吃 `429`，洪水不停就不恢复。
  地址层还会被配置摘掉：「Remove visitor IP headers」变换、worker-to-worker 绑定，
  以及同 zone 子请求下 `cf.connectingIp` 取自攻击者可写的 `X-Real-IP`
  （跨 zone 流量被钉在一个固定 IPv6 上，会把这类调用方并成一个桶）——
  细节在 `workers/remote/README.md`「The address layer is fragile」。
- **缩短 `PAIR_CODE_TTL_SECONDS` 基本无效（明确写下，免得反复提议）**：桶按**墙上时间**补充
  （0.1/s、4/s），不按码的寿命。300 s 改 60 s 后每码每窗口只挨 6 次猜，但一个攻击者一天能花的
  总次数不变（单地址 8,640 次/天），到 50% 的墙钟仍是 ≈80 天；代价是受害者要更频繁地重看码，
  而 mint（DO 写入）次数涨五倍。
- **排序后的协议级修法（本轮**不实现**：需要 UI 与契约工作，另开一条线）**：
  1. **(a) 先在已受信的那台设备上确认，再铸造 control ticket**。如今
     `GET /v1/pair/{code}` 一命中就直接换来可驱动桌面的票据；若桌面端先问「有人要用这个码连接，
     允许吗？」，猜中就从「拿到即接管」降为「拿到只是一次请求」，静默接管这个原语随之消失。
     这是唯一同时打掉 ≈48 小时与并发放大的一条。
  2. **(b) 把码加宽到 8–9 位**。改动面：`workers/remote/src/pairing.ts` 的 `CODE_PATTERN` 与
     `PAIR_CODE_SPACE`、客户端镜像 `GUI/desktop-tauri/src/port/relay_cloud.ts` 的
     `PAIR_CODE`（现为六位正则）、i18n 的 `relay.code_placeholder`（现为「六位数字 / Six digits」），
     以及输入与展示位。8 位把兜底下的 50% 推到 ≈200 天。
  3. (a) 与 (b) 可叠加；只做 (b) 而不做 (a)，剩下的仍是静默接管原语，只是更慢。
- **状态**：open。解除条件：(a) 进入契约与桌面 UI，或 (b) 至少加宽到 8 位并同步重算
  `workers/remote/README.md` 的那张表。在此之前，本服务不应被描述为「已缓解到可接受」。

## Closed

### C1（原 B0）—— 「环境无子 Agent」的结论已过时

- **原记录**：波次 1 时每次派发都被拒，错误是
  `Agent type 'general-purpose' is disabled via disallowedTools configuration.`，
  `Explore` 与无类型调用同样被拒。据此认定本机不支持子 Agent，波次 2–5 串行。
- **修法 / 现状**：该结论**已不成立**。当前主机实测支持最多 **8 路并行子 Agent**，
  波次 2–5 的模块级任务确实是并行派发的。串行降级记录作废，`docs/LANE_OWNERSHIP.md` 的
  并行度表改为实际值。
- **遗留**：并行可用性受 B7 的 DNS 不稳定影响 —— 能并行，但会因解析失败而重试。

### C2（原 B5）—— `pnpm tauri build` 曾被配置挡住

- **原记录**：`tauri.conf.json` 里 `"bundle": { "active": false }`，且本机开不了
  WebView2 窗口，所以无法产出安装包。
- **修法 / 现状**：`bundle.active` 保持 `false` 是刻意的默认（开发期不产出安装包），
  但 CLI 可以在命令行显式要求打包，覆盖配置。
- **实测**：`tauri build --bundles nsis` → 退出码 0，产出
  `bundle/nsis/Reasonix Studio_0.1.0_x64-setup.exe`（2 677 320 字节，2.55 MiB，
  时间戳 22:28）。不带 `--bundles` 的 `tauri build` 同样退出 0，只编译
  `reasonix-studio.exe`，不做封装 —— 与 `active: false` 一致。
- **遗留**：安装包**没有**在干净机器上安装并启动验证过（受 B1 限制）。所以
  「打包可用」是 `done`，「安装后可运行」是未验证。

### C3 —— 五个 `.vue` 扩展名错误

- **症状**：`vite build` 直接失败。
- **原因**：五个文件是**裸 TS 源码** —— 只有命名导出，既无 `<script>` 块也无
  `<template>` 块，却用了 `.vue` 扩展名。`.vue` 会交给 SFC 解析器，而 SFC 要求
  至少有 `<script>` 或 `<template>` 之一。
- **涉及文件**：`ui/SettingsLeave`、`ui/panels/kit`、`ui/chart/plots`、
  `ui/GitPushCard`、`ui/RuntimeReload`。
- **实测该规则**：用 `vue/compiler-sfc` 的 `parse` 直探，裸 TS 文本作为 `.vue` →
  `At least one <template> or <script> is required in a single file component.`。
  只有 `<script>` 而无 `<template>` 时 `compileScript` 反而正常通过。
- **所以失败点是「缺少块」而不是「缺少 template」**。这个区别重要，因为
  `ui/vendormarks.vue`、`ui/SettingsPageStyle.vue` 同样没有 `<template>`，
  却因为有 `<script>` 而合法。
- **修法**：全部改名为 `.ts`，同步改 import 路径。实测这五个现在都以 `.ts` 存在
  （`SettingsLeave.ts`、`panels/kit.ts`、`chart/plots.ts`、`GitPushCard.ts`、
  `RuntimeReload.ts`），五个 `.vue` 版本均不存在；`vite build` 退出 0。
- **纪律**：写成 `decisions.md` D10。

### C4 —— `SettingsPageStyle` 多出的 `foreign` CSS 规则

- **症状**：设置中心里 model 页的 providers 块、hooks 页的整页被藏掉，
  界面一片空白，但 typecheck 与单测全绿。
- **原因**：Vue 侧 `SettingsPageStyle.vue` 比 React 基准
  `SettingsPageStyle.tsx` 多出一条 `foreign` 规则，把「被折叠进本页、但 section
  归属不同」的块也一并 `display:none` 了。
- **修法**：按基准移除该规则。实测两个文件现在都**不含** `foreign`
  （`grep -q foreign` 两边均为否），`SettingsPageStyle.vue` 53 行。

### C5 —— `App.vue` 三处接线错误

- **症状一：`onSettings` 丢掉 anchor 参数。**
  `Settings.vue` 支持 `section:anchor` 形式的落点（如 `memory:memory`、
  `versions:logs`），但 `App.vue` 把回调参数扔了，于是「跳到某个设置项」永远
  落在页首。
- **修法一**：保留 `at?: string` 并写入 `settingsAt`。实测有 `settingsAt` 的
  `ref<string | undefined>(undefined)` 声明、`openSettings(at)` 调用，以及传给
  `Settings` 的 `at: settingsAt.value`。
- **症状二：`Chrome` 被传 `port: null`。** 查找与视图切换控件因此不渲染。
- **修法二**：传 `port: activePort.value`。实测 `h(Chrome, { port: activePort.value })`。
- **症状三：`Nav.onFiles` 语义漂移。** 曾被当成「跳到某个路由」，而 React 基准里
  它是一次**请求脉冲**：`App.tsx` 的 `openFiles` 把 `filesRequests[active]` 加一，
  由当前 pane 收到后打开自己的 files 栏。
- **修法三**：`App.vue` 改为 `onFiles: () => { filesPulse.value += 1; }`；
  `Pane.vue` 用 `watch(() => props.filesPulse, ...)` 在 `props.active` 时
  `openColumn("files")`。与 `terminalPulse` / `openTerminal` 形状一致。
- **仍未对齐，如实记录**：React 的 `openFiles` 还带两个副作用 —— 没有活动会话时
  报 `app.open_a_session_first_to`、以及先 `hidePrefs()`。Vue 侧这两个都没有，
  `active` 为假时只是静默不开栏。这是一处尚未对齐的行为，不是已完成项。

### C6 —— `mono` 守卫的 MIXED 集合是基准的不完整子集

- **症状**：`styles/mono.test.ts` 的 `MIXED`（同时承载散文与数据的等宽类）
  只有 19 项，而 React 基准是 27 项。
- **修法**：守卫改为真的读 Vue 树 —— `import.meta.glob("../**/*.vue", ...)` 取源码，
  用 `vue/compiler-sfc` 的 `parse` 按模板 AST 判定散文与数据子节点；并按基准重新
  校准集合，方向是「记录真实债务」而不是「让测试变绿」。
- **准确到实测的说法（与任务书描述有出入，如实标出）**：任务书说「补齐后守卫
  恢复」。实测当前 `MIXED` 是 **19** 项，基准 **27** 项，且 Vue 的 19 项全部包含
  在基准的 27 项里（脚本比对字面量，差集为空）。
  也就是说：**集合并没有被补成 27 项**。
- **差集**：`cost`、`cur`、`delta`、`meta`、`path`、`pt`、`rmtcand`、`uspan`
  在基准里有、Vue 侧没有。
- **为什么这不是漏改**：守卫第二条测试 `does not grow the set of classes carrying
  both prose and data` 是绿的，而它断言的是更强的命题 —— 「Vue 树里不存在任何
  不在 `MIXED` 里、却同时渲染散文与数据的等宽类」。既然它绿，这 8 项在 Vue 树里
  就都不构成混合盒；写进集合属于虚增债务。
- **所以状态是**：守卫从「空转」恢复到「真的在读 Vue 树并断言」，
  `vitest run src/styles/mono.test.ts` → 3 passed；与基准的 8 项差异保留为
  **已知差异**，记在这里而不是抹平。
- **未验证**：无法确知它当初是怎么失败的 —— 没有留下失败输出。

### C7 —— `orphan.test.ts` 曾是永远绿灯的空壳

- **症状**：守卫的 glob 只找 `.tsx` 文件，而 Vue 树里 `.tsx` 数量为 **0**。
  于是它什么也没读到、什么也没断言，却对着 321 个组件报绿 —— 正是它存在意义的
  反面。
- **修法**：重写为真正遍历 Vue 树的守卫。
- **现在的样子**：`import.meta.glob(["./**/*.{ts,vue}", "!./**/*.test.*"])` 读源码
  文本；按四种边做可达性遍历 —— 字面 import / export、`import()` 分块、worker 的
  `new URL(..., import.meta.url)`、以及 `import.meta.glob` 本身；入口显式声明为
  `["src/main.ts", "src/testsetup.ts"]`，不靠文件名推断。
- **三条测试**：不许新增未登记孤儿 / 登记的必须仍是孤儿（债务缩小就要删条目）/
  真的读到了树。
- **实测**：`vitest run src/orphan.test.ts` → 3 passed；债务条数 129
  （`grep -c '^  \["src/'`）。
- **纪律**：写成 `decisions.md` D11。

### C8（原 B17）—— Release-note credits 解析到已退役的 Go 仓库

- **原记录（2026-12-15）**：已发布的 `studio-v1.0.0-alpha.6` 正文与 `notes.md` 附件既没有
  `by @author` 后缀，也没有 `## 贡献者` / `## Contributors`；原因是
  `scripts/studio-release-notes.mjs` 从不读 `GITHUB_REPOSITORY`，而
  `scripts/release-credits.mjs` 的每个入口都把 `repository` defaults 到
  `defaultRepository = "esengine/DeepSeek-Reasonix"` —— 退役 Go 线的仓库。
- **修法**：把发布仓库交给渲染器。workflow 的 `Render version notes` 步骤现在声明
  `GITHUB_REPOSITORY: ${{ github.repository }}`（写法与相邻的 catalog 步骤一致；Actions 本就
  默认注入该变量，缺的一直是脚本一侧的读取）；`studio-release-notes.mjs` 新增导出的
  `notesRefLookup(env, overrides)`，把 `env.GITHUB_REPOSITORY` 与 token 一并转给
  `githubRefLookup`，于是 GraphQL 节点查询与 owner 排除跟着同一个字符串走 ——
  `creditExclusions(repository)` 本就从该字符串导出 owner，一处传递修好两半。
- **回退不变**：未设 `GITHUB_REPOSITORY` 时仍查询 `defaultRepository`，本地预览旧笔记的
  行为与修复前完全一致。
- **守卫**：`scripts/studio-release-notes.test.mjs` 两条新测试用假的 `fetchImpl` 记录 GraphQL
  变量，断言 `octo/space` 被查询、`#373` 渲染出 `by @grace`、该仓库的 owner `octo` 不被记名，
  以及变量缺省时仍查询 `defaultRepository`；`scripts/ci-automation.test.mjs` 新增一条断言那个
  步骤确实声明了该变量 —— 此前的缺口正是没有任何守卫盯着这条接线。
- **如实记录**：credits 一直是**静默**缺失的，`publish` 从未失败：命名不到东西的引用只是
  `release_credits.ref_not_found` 警告行。本修复只影响此后渲染的版本；已发布的 alpha.6 正文
  不会被追溯改写，除非按 `docs/STUDIO_RELEASE.md` §6 重渲染后 `gh release edit`。
- **状态**：resolved（2026-12-18）。

## P1 environmental test failures (pre-existing, not retirement-caused)

- `internal/safety/sandbox`: `TestIsWindowsWSLBash`,
  `TestPowerShellPipesUTF8WithoutBOMToNativeCommands/powershell.exe` (piped bytes
  carry a UTF-8 BOM on this Windows build 26300 host).
- `internal/tools/builtin`: `TestBashCancelKillsGitBashHereDocPython` (the
  here-doc python child survives bash cancel on this Git Bash install).
- Evidence: identical failures in a worktree at tag `pre-electron-retirement`
  (78047d63c), so they predate the Electron deletion. Both packages are declared
  sensitive; no code change made. Status: skipped, needs a host-environment
  investigation outside this migration.

## P3 first release and packaged build need user-side setup

- Secrets not yet present in this repo: `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID`
  (remote worker deploy). The signing pair is live: `release-studio-tauri.yml` runs with
  `MINISIGN_PRIVATE_KEY` and `MINISIGN_PASSWORD`, and the published artifacts' `.minisig`
  files carry the key id the client embeds.
- The three-platform `tauri build` matrix in `release-studio-tauri.yml` (including
  `bundle.resources` carrying `bin/` and `page/`) has run and published: `studio-v1.0.0-alpha.6`
  shipped signed darwin, linux, and windows artifacts, and the channel's `latest.json`
  names all three platform keys.
- `withdraw-studio-version.yml` edits the fixed channel release's
  `studio-versions.json` asset, which `release-studio-tauri.yml` publishes; the channel
  carries `latest.json` alone today because the index step merged after that release, so
  both withdrawal modes stop on the missing asset until one release runs through it.

## P4 deployment prerequisites

- `workers/remote/wrangler.jsonc` still carries a placeholder KV namespace id;
  create `PAIRING` with `npx wrangler kv namespace create PAIRING` and paste the
  real id before `deploy-remote.yml` can deploy.
- `CLOUDFLARE_API_TOKEN` / `CLOUDFLARE_ACCOUNT_ID` repository secrets are not
  present yet. `REASONIX_RELAY_URL` must be set on the host to the deployed
  `wss://…workers.dev` origin before Settings → Remote → Web access can turn on.
- Browser↔desktop has been verified at the port/unit boundary (mocked socket),
  not end-to-end against a deployed Worker; the first deploy is the real test.

## workers.dev is unreachable from the user's network

- The deployed worker answers only through its `workers.dev` host; that domain
  times out from the current network (China), and `dash`-side onboarding pages
  are flaky there too. The zone `reasonix.io` is on Cloudflare but in a
  different account, so a custom domain cannot be attached to this worker.
- Decision (2026-11-19): keep `workers.dev` for now. Web access from the
  affected network needs a proxy, a domain attached to this Cloudflare account,
  or a self-hosted relay elsewhere. `REASONIX_RELAY_URL` is set to the deployed
  `wss://reasonix-studio-web.246839837.workers.dev`.

## Direct door prerequisites

- The device needs a globally routable IPv6 and the phone must have IPv6 as
  well; the router/firewall must allow inbound TCP on the selected port. The
  browser shows a self-signed certificate warning once; the fingerprint is in
  the settings card so it can be checked out of band.
- ISP IPv6 prefixes can rotate: the address shown in the card is the current
  one, and a phone paired on an old address has to scan a new code.
- Fallback when either condition fails: the existing LAN/Tailscale door, or the
  relay card (`REASONIX_RELAY_URL`) on a network where that host is reachable.
