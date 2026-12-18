# 窗口模型：列、子屏、浮层与屏

本文说明 `tui-ui` 的窗口模型：一帧里的列、列内子屏、屏、浮层如何组织，输入如何变成结构变更，以及十个 `Screen` 的落点与退路。各屏版面与构件见 [components](./components/README.md)

## 1. 术语与所有权

屏回答这一列显示什么（`Screen`），视图是屏的状态与绘制实现（`ViewStates` → `View`），列是握屏、宽度权重与返回栈的横向窗格（`Column`），`WindowId` 是列身份（只增不回收），浮层（`popup::Overlay`）叠在内容上、不占列也不参与列宽，子屏（`Inset`）是列里的一块：宿主屏报出槽位矩形，另一屏的视图画在那里

`WindowManager` 是结构状态的唯一写入口：开合、换屏、压栈弹栈、焦点、子屏、宽度与浮层都在这里；打开类经 `Ui::apply_ops`，关闭类经 `WindowManager::apply`。`ViewStates` 按 `Screen` 建视图：`Launchpad`/`Sessions` 各一个，`Chat`/`Trajectory` 按会话，`Page` 按页面，`Files` 按根。`Shell` 持会话与 `attached`，UI 只读；附着与脱离经 `UiAction::Attach`/`Detach` 交回 app

## 2. 列模型

```text
Column { id: WindowId, screen: Screen, weight: u16, width: u16, back: Vec<Screen>, insets: Vec<Inset> }
```

- 一列同一时刻一个屏；`Screen` 是身份而非视图实例，换列、压栈、弹栈不销毁视图
- `WindowId` 单调递增，关掉的 id 不回收；异步命令拿着它回来时，列不在就落空
- 同一屏身份不应同时显示在两列：`landing`、`open`/`open_at` 先查同屏列，有就只聚焦；`show` 接管导航屏前把别列返回栈里的同屏摘掉（`unpark`）
- `Chat` 只能从 `open_chat`/`attach` 进，`show` 直接拒绝；一列最多拥有一个会话（屏上或栈里，`session_of` 查两处），换绑先清栈里的会话并把被顶替者交回 `detach`
- `Screen::is_navigation()` 把 `Launchpad`/`Chat` 之外的屏算导航类：`show` 摘历史、`Back` 栈空关列、`Esc` 默认语义都按它判；`Files` 虽算导航类，默认落点仍是新列
- 单例由身份与路由共同保证：`Launchpad` 一个，`Sessions`/`Settings`/`Help`/`Doctor` 各一个，`Files(root)` 按根唯一，`Chat(sid)` 按会话唯一

返回栈上限 8，满时挤掉最老一条。从页面进入另一会话时 `open_chat_at` 先清栈里的会话条目；落地页选中最近会话会把落地页压栈（`Esc` 回得去），首句新建或从另一条对话进入则清空整条栈。会话被删走 `SessionGone`：屏上是它就回落地页，别列已有落地页就关掉本列，栈里的直接摘掉。关整列时当前屏与栈一起交回，对每个 `Chat` 各发一条 `Detach`

### 2.1 列内子屏

```text
Inset { id: InsetId, screen: Screen, host: Screen, slot: Slot, rect: Rect }
```

- 子屏是列里第二块屏：宿主屏自己排版，把可用区域的矩形写进 `Surface::slots`（列内坐标，名字是槽位）；列合成按槽位名把子屏的视图 `Area` 到那个矩形上，叠在宿主之上，`Layer::opaque` 挡住下层的命中区
- 可见性归宿主：宿主这一帧不报槽位就是不画，`rect` 清零接不到点击；身份、视图状态与计划都留着（计划里宽度是 0），所以 `t` 仍能收起，宽回来第一帧恢复
- 一个槽位同时只放一块：换人时 `open_inset` 把旧屏交回调用方发 `Unview`；同一屏身份全帧只显示一份，已在列里开着就只聚焦（`landing` 的 `FocusInset`）
- 宽度由管理器算，不由宿主算：`inset_room(列宽, 宿主屏)` 取列宽 45% 夹在 34–56，并先留宿主最小宽与一列分隔；给不出 34 列时计划宽度是 0，宿主当这一帧没有槽位
- 子屏记着开在哪个宿主屏上（`host`）：宿主屏被换掉、停在返回栈里或整列没了，`reconcile_insets` 在结算点移除它并按屏类型发 `Unview`/`Detach`
- 首版只放只读屏（`Screen::is_insettable` 排除落地页、对话与会话管理）：附着、会话级浮层与媒体保活仍只由列回答

## 3. 宽度、压缩与折叠

- 横向一排是 `Stack`，列间固定一列 `│`；`widths_of` 先给每列最小宽，剩余按权重回补，份额低于最小宽的列钉住不参与
- 最小宽：对话与落地页 44、轨迹 34、列表类 28；硬下限 36 / 28 / 24。放不下先按硬下限压缩，再从最右的非焦点列折叠；只剩焦点列时它吃满整帧，可低于硬下限，焦点列永不折叠
- 折叠只影响 `Plan { placed, folded }`：身份、屏、会话绑定、返回栈与末次宽都不动；折叠列不补帧、不画屏、不在矩形表里，宽回来第一帧恢复。`«`/`»` 画在页边距角上，标记格不归任何列
- 新列权重默认取现有列平均值（不低于 1），默认 100；拖动后权重改写为像素量级
- 开列宽度 `OpenWidth::{Auto, Frame(p), Source(p)}` 只在插列那一刻换算一次：按整帧或来源列当前宽的百分比取目标列数（四舍五入），再抬到该屏最小宽，最后由目标列数反解权重。相对宽只在开列时用一次，之后就是普通权重列，拖动与缩放照常
- 百分比让位于其他列的最小宽：目标吃掉可用宽时其余列先钉在最小宽，新列拿剩下的；目标低于最小宽时按最小宽开。取整零头仍按 `widths_of` 的规则给最左列，实际宽度可能差 1 列
- 分隔线整列是拖动源，命中 id `pane:divider:<left>`；按下开始 `ResizeDrag`，只改相邻两列。拖动按“起始点 + 当前指针”绝对换算，不叠加位移，下限取当前档位，每次把权重改写成本次实际宽。`Alt+,`/`Alt+.` 把焦点列权重加减 20
- 列内子屏不进这里的任何一步：宽由 `inset_room` 按列宽算、由宿主让位，折叠与拖动都只看列

## 4. 焦点与输入归属

- `WindowManager.focused` 是下标，但生产路径一律按 `WindowId` 找列；开列关列会让下标漂移，不能把下标存进命令
- 键盘归属由 `FocusPath { column, inset, overlay }` 回答，三层由外向内：栈顶可见浮层 → 焦点列里的子屏 → 焦点列；结构一变就重取，不拿旧路径投递
- 点击先归列再归子屏：`focus_at` 按命中矩形换焦点，落在子屏里就把键盘交给它，落在宿主内容上就交回宿主屏；分隔线是调宽，不换焦点
- 滚轮按指针位置路由：落在子屏上就交给子屏，否则交给那一列的屏，都不改焦点；浮层按 `owns_scroll` 决定是否放给正文
- 子屏是键盘屏障：全局键与列级 `Alt` 键在它之前解析，其余它没接的键不再透给宿主屏；所以子屏里的跨屏导航要先把键盘退回宿主屏
- 子屏这一帧没画出来（宿主没给槽位）就清掉它的焦点，键盘回宿主屏，不停在看不见的地方
- `Alt+←`/`Alt+→` 换焦点列，`Alt+\` 把焦点搬到落地页（没有则新开），`Alt+W` 关焦点列
- caret、键位上下文与速查都按焦点视图取（`focused_view`）；`focused_session` 在子屏持键盘时为空，会话级浮层的宿主改由焦点列回答（`popup_host`）
- 会话级浮层只在焦点列是 `Chat(sid)` 且宿主是该会话时可见（`popup_host`）；请求面板属于对话屏自己的版面，非焦点列也由那一列的 `ChatView` 照常画，但键盘、补全仍只归焦点列。落地页补全是屏幕级浮层（`host=None`），只在焦点列是 `Launchpad` 时存活，离开时由 `sync_completion` 收掉
- 渲染按同一份模型：`windows.layout` 出 `Plan`，只给 `placed` 列 `Surface`，横向排这些列并插 `│`，列里再按槽位叠子屏，最后叠浮层与通知

## 5. 消息：从输入到结构变更

“消息”指归一化输入事件 `InputEffect`，不是会话聊天消息

```text
InputEffect → dispatch_one → Vim 输入位 → 根命令/指针/拖拽/列/屏效果
  → Outcome { actions, ops, tasks }
  → Ui::apply_ops → Applied { commands, structural }
```

Vim 拦截在生命周期锁之后、根命令之前：`Effect::Key`、`Action::Escape` 与普通模式下的 `ToggleReplace` 只问当前输入位，返回 `true` 就结束这条消息；Vim 关闭或输入位不吃这个键时原链路照旧。这样插入态第一次 `Esc` 只回普通模式，全屏草稿不会先被关掉

### 5.1 只收集，不就地改

- 视图与浮层不碰窗口集合：walk 期间只把“要发生什么”写进 `Outcome.ops`，把“交给宿主做什么”写进 `Outcome.actions`
- 一条消息走完 `dispatch` 立即执行产出的 `ops`；`apply_ops` 是结构变更的唯一执行点，打开类先过路由表，绑定与关闭类交给 `WindowManager::apply`
- 一批消息逐条走：每条 ops 落地后下一条重新解析 `FocusPath`；`Applied.structural` 表示列、浮层或焦点变过；重画由 app 主循环在消费事件后统一整帧合成，不由消息回报
- `UiAction` 是 UI 交给宿主的命令，app 是唯一执行者，覆盖会话与请求、目录与设置、本机三类

`Op` 有八种：

| `Op` | 语义 | 执行者 |
| --- | --- | --- |
| `Open { screen, target, width }` | 打开一屏；`Target::{Default, Push, NewColumn}` 决定默认落点、原地压栈还是强制新列，`OpenWidth` 只给真正新开的列 | `Ui::apply_ops` → `land` → `landing` |
| `Bind { screen, anchor, life }` | 注册屏生命周期绑定 | `WindowManager::apply` |
| `OpenInset { screen, slot }` | 在焦点列里嵌一块子屏；槽位名由宿主屏认领，落点见 §2.1 | `Ui::apply_ops` → `land_inset` |
| `CloseInset { screen }` | 收掉显示这一屏的那块子屏 | `WindowManager::apply` |
| `OpenOverlay { host, overlay }` | 压一个浮层；`host = None` 是屏幕级 | `Ui::apply_ops` |
| `Back` | 退一层：焦点在子屏先收子屏，否则弹返回栈；栈空时导航屏走 `close_focused` | `WindowManager::apply` |
| `Close(Scope)` | 关屏、关列或按宿主与种类收浮层 | `WindowManager::apply` |
| `SessionGone(sid)` | 会话被前端删除后的归位 | `WindowManager::apply` |

### 5.2 路由表

`landing(screen, target, total)` 只算落点，不执行：

| 屏 | 已显示同一身份 | `Target::Default` | `Target::NewColumn` |
| --- | --- | --- | --- |
| 导航页（会话管理、设置、帮助、诊断） | 只聚焦 | 替换来源列并压栈 | 新列，不压栈 |
| `Files(root)` | 只聚焦 | 来源列左侧新列；放不下拒绝 | 同左 |
| `Chat(sid)` | 只聚焦；停在别列返回栈里则叫回那一列 | 焦点在落地页（最近会话压栈、首句清栈）或会话屏（列表压栈）：原地进入；其余新列；放不下退回来源列 | 新列；放不下拒绝 |

- 身份已存在时以已有列为准；`Target::Push` 只由落地页最近会话使用，落点同 `Default` 但把落地页压栈
- `Chat` 默认落点放不下时退回来源列；明确要求新列或 `Files` 放不下就拒绝并提示差多少列
- 子屏不经这张表：`land_inset` 先过 `is_insettable`，再看这一屏是否已在列里（只聚焦并提示）或在别的子屏里（只聚焦），都没有才在当前焦点列开一块

### 5.3 附着与新建

- `land` 对 `Chat` 只发 `UiAction::Attach { session, target: AttachTarget::{Column(id), PushColumn(id), NewColumn(width)} }`
- app 都先 `shell.attach`，成功后才动 UI：`Attach` 走 `ui.attach`，新建走 `ui.open_chat`；`Ui::attach` 先建视图（保证附着后第一批按键有落点），再按目标落列，被顶替的会话交 `shell.detach`
- 从页面进入会话时压栈，落地页最近会话走 `push_chat_at`；首句新建与从另一条对话进入清空返回栈；目标列已关则退回焦点列
- 新建走 `StartPrompt`/`NewSession`/`Fork`：`PendingStarts` 按 `CommandId` 记住目标列，`created` 回来后才 attach、`open_chat`，再发首句

### 5.4 渲染前的对账

`Ui::sync` 在渲染与输入分派前各跑一次，顺序固定：`prune_sessions → prune_files → refresh_folded → sync_lifecycle → sync_requests → sync_picker → sync_branch → sync_completion → sync_launchpad_skills → settle`

- `prune_sessions`：扫当前屏、返回栈、列内子屏与 `ChatView`，会话不在前端里就发 `SessionGone`，并清掉它的浮层与视图；`prune_files` 在根不在任何列或子屏时丢掉 `FilesView`
- `refresh_folded`：先按宽度与焦点重算折叠集合，后面的请求对账才知道哪些对话列可见
- `sync_requests`：每条可见对话列各查待处理请求，该开窗的开窗、该收的收，新窗把焦点拉回宿主列；`sync_picker`/`sync_completion` 按能力位、目录与焦点屏草稿收掉画不出的选择器与过期补全

渲染只读；`sync` 是画之前唯一的对账点

### 5.5 屏生命周期绑定

- `Op::Bind` 或 `Ui::bind_screen(screen, anchor, AnchorLife)` 把一屏绑到锚屏；按屏身份记录，同屏重复绑定覆盖旧锚，自绑忽略；两侧都必须已在列里（当前屏或返回栈）
- `Destroyed` 在锚屏从所有列消失时触发；`NotForeground` 在锚屏不再是任何列当前屏时触发；折叠列仍算前台
- 触发后按关屏语义退出：有栈先弹，栈空关列；只剩一列换成落地页，不退出程序；绑定屏自己也可以是锚，关闭会级联
- 结算点：关闭类在 `WindowManager::apply` 末尾，打开类在 `Ui::apply_ops` 批次末尾；`show`/`open_chat`/`attach` 落地后立即结算，`sync` 末尾兜底；绑定屏不在任何列时条目自动清掉
- 列内子屏走同一批结算：`reconcile_insets` 在 `Ui::settle`（原 `settle_bindings`）里与绑定量一起结算，宿主命令进同一份 `applied.commands`

## 6. 浮层

浮层不占列、不影响列宽、不参与返回栈，只按宿主和种类叠在内容上

```text
Stack
└── Entry { host: Option<SessionId>, overlay: Box<dyn Overlay> }
```

- `host = None` 是屏幕级浮层，恒可见；`host = Some(sid)` 是会话级，只在宿主是焦点会话时可见与收键盘
- 同一会话只有一个槽：`set_session` 用新窗口替换同宿主旧窗口；屏幕级按 `OverlayId` 同类替换
- `insert` 按 `Overlay::rank()` 从低到高插入，同 rank 落在最上面；`focus(attached)` 返回栈顶可见层，下层自动失焦
- 栈顶浮层可自报 `keymap_context`：路由把它排在 `OVERLAY` 之上，宿主屏、`EDITOR` 与 `GLOBAL` 之前解析，同名键先归浮层；速查面板也按这层收 keymap 条目。文本位握着键盘时返回 `None`，方向键留给编辑器
- 各 `OverlayId` 与对应策略见 [overlays.md](./components/overlays.md) 与 [overlay-kinds.md](./components/overlay-kinds.md)
- 点外收起、滚轮穿透与 `Ctrl+C` 语义由浮层自己回答；视图侧关闭统一发 `Op::Close(CloseScope::Overlay { host, kind })`，状态驱动的关闭由 `sync` 直接清槽
- 面板遮罩（`PanelShield`）只是留白兜底：落点上有画在它上层的可选文字时让位，浮层里的输入位因此点得进、也落得了 caret；遮罩背后的正文与下层命中照旧挡住
- 请求面板是对话屏的底部版面，不是浮层：待答请求由 `sync_requests` 逐 `ChatView` 对账，面板在时接管底部，键盘与 caret 只归焦点列

### 6.1 提示层（绑定提示）

提示层不是浮层：不占键盘、不参与 `FocusPath` 与键位上下文，也没有栈，同一时刻至多一块

- 绑定挂在命中区上：`HitRegion.tip` 携带不透明的 `HitTip`，载荷是 `rikka_tui::tooltip::Tooltip`；`Trigger::{Hover { delay_ms }, Click}` 决定 500ms 停留显示还是点击常驻
- 渲染完成后 `refresh` 把带载荷的命中区与帧坐标锚点缓存进交互态，下一帧合成；悬停提示等停留计时满（`wants_frame` 补帧），点击绑定在命中时钉住
- 叠层：列内容与浮层之上、通知之下；`Layer.opaque` 挡住自己的矩形；有浮层、挂起或退出确认时不画，钉住的随之收起
- 收起：悬停离开、点击、失焦、触发源消失即收；钉住的常驻到点外点击（整次点击吞掉）或 Esc，滚轮与失焦放行并收起
- 内容里的可点组件用 `tooltip:` 前缀登记命中，载荷带 `Action` 时由分派层执行；普通点击让当前悬停提示重新计时
- 摆放与外观：贴组件矩形，上优先、放不下翻下、夹在帧内；面板风（`tool_background` 底 + `overlay_border` 圆角），见 [design-spec.md](./design-spec.md)

## 7. 十个屏与模型的关系

| 屏 | 类别 | 默认落点 | 进入方式 | 退路 |
| --- | --- | --- | --- | --- |
| `Guide` | 根屏（仅引导循环） | 单列根屏 | 无适配器且找到启动组时由引导循环直接进入 | 空白屏；`Esc` 无效；`Ctrl+C` 按浮层→空屏的顺序收起，空屏再按退出 |
| `Launchpad` | 根屏 | 启动时的单列；`Alt+\` 没有则新开 | 启动、`/new`、列关闭后回落 | `Esc` 清草稿不关；`Ctrl+C` 清稿后关列 |
| `Chat(sid)` | 根屏 / 会话 | 原地进入或新列 | 最近会话、列表 Enter、`/sessions <sid>`、新建、分叉，均经 attach | `Esc` 空稿退栈；`Ctrl+C` 关屏 |
| `Sessions` | 导航页 | 替换来源列并压栈 | `Ctrl+S`、`/sessions`、`/resume` | `Esc` 退栈；`q`/`Ctrl+C` 关屏 |
| 设置 / 帮助 / 诊断 | 导航页 | 替换来源列并压栈 | `Ctrl+,`/`/settings`、`/help`、`/doctor` | `Esc` 退栈；`Ctrl+C` 关屏 |
| `Providers` | 导航页 | 替换来源列并压栈 | `/provide`（适配器声明供应商目录或模型编辑时才有补全），经 `UiAction::LoadManageSupport` 取支持矩阵 | `Esc` 退栈；`Ctrl+C` 关屏；不作为子屏 |
| `Files(root)` | 内容屏（导航类） | 来源列左侧新列，宽取来源列的 30% | `Ctrl+B`、`/files`（`/tree`） | `Esc` 退栈，栈空关列；`Ctrl+C` 关屏；`Ctrl+B` 再按关列；从对话唤起时随该对话销毁 |
| `Trajectory(sid)` | 只读旁列（导航类） | 焦点列右侧新列，放不下拒绝 | `Ctrl+T`、`/trace`（`/track`）；会话屏选中会话按 `t` 嵌进本列右侧（§2.1） | `Esc` 与屏内 `Ctrl+T` 退栈/关列；`Ctrl+C` 关屏；从对话唤起时随该对话销毁；作为子屏时随宿主屏收 |

- 对话是唯一需要 IO 才能落地的屏，`show` 拒绝它，入口只有 `open_chat`/`attach`；关列只把会话交回 `Detach`，`ChatView` 仍留在 `ViewStates`，草稿与滚动仍在；只有会话被前端删掉才走 `prune_chat`
- 文件树是内容屏但 `is_navigation()` 为真，可停在返回栈里；Enter 与双击文件插入发起列（若仍是可见对话），否则取最左可见对话，插入后焦点留在树上；双击目录仍是展开/收起
- `Ctrl+B` 从对话唤起时追加 `Op::Bind { Files(root), Chat(sid), Destroyed }`，对话列关闭或会话被删时树一起关闭；从落地页或 `/files` 打开的不绑定
- 文件树的两个入口（`Ctrl+B` 与 `/files`）统一按 `OpenWidth::Source(30)` 开列：来源列是唤起时的焦点列（对话页或落地页），低于最小宽时按最小宽开
- 轨迹列落地即绑到 `Chat(sid)`（`Destroyed`）：对话从所有列消失时轨迹按关屏语义退出；对话只是被页面盖住、停在返回栈里时仍算存活，轨迹留着
- 会话屏的轨迹面板（子屏）由列表选中项决定看谁：`t` 开合，焦点在列表时跟随选中项更换 `Screen::Trajectory(sid)`，换人走同槽位替换；只读屏、不附着会话，`View` 与附着共用补历史那一段：把投影升到完整档，缺投影或有缺口时按页回放，回放没落地时屏上显示「正在载入轨迹」

## 8. 关闭路径

`Esc`（`Op::Back`）与 `Ctrl+C`/`q`（`Op::Close(Screen)`）是两条不同的关闭路径，焦点在子屏时两条都先收子屏、把键盘交回宿主屏，不弹宿主列的返回栈：

| 操作 | 有返回栈 | 栈空、导航屏 | 栈空、根屏（落地页 / 对话） |
| --- | --- | --- | --- |
| `Op::Back`（`Esc`） | 弹栈；弹出的屏若是会话则 detach | 最后一列换回落地页；多列关掉焦点列 | 无动作 |
| `Op::Close(Screen)`（`Ctrl+C`/`q`） | 弹栈；弹出的屏若是会话则 detach | 关列；最后一列 detach 全部会话后 `Quit`；多列只移除焦点列 | 同导航屏 |
| `Op::Close(Column)`（`Alt+W`/`Ctrl+B`） | 关整列（当前屏 + 栈） | 同上 | 同上 |

- `Back` 的栈空分支 `close_focused` 只在导航屏触发，根屏按 `Esc` 不关列；`Ctrl+B` 在文件树上直接发 `Op::Close(Column)`，从对话唤起时同批追加 `Op::Bind`
- `Ctrl+C` 在对话里草稿非空先清稿，空稿需二次确认（见 [request-panel.md](./components/request-panel.md)）；请求面板握着键盘时先清当前输入框，清不了才回落到这条关屏节奏；打断运行中的回合走 `Esc`

## 9. 代码入口与扩展

按关注点找：窗口与列在 `window/`，列内子屏在 `window/inset.rs`，落点与分派在 `routes.rs`、`dispatch.rs`，视图与合成在 `view/`，浮层协议与栈在 `popup/mod.rs`，与前端对账在 `sync.rs`；逐文件见 [INDEX.md](../INDEX.md)

新增一屏：

1. 定类别（根屏/导航屏，内容屏是否进返回栈），加 `Screen` 变体与 `is_navigation`，在 `min_width`/`hard_min_width` 给宽度档
2. 在 `ViewStates` 给实例与 `ensure` 分支；文件树按 key 存，页面按 `Page` 存
3. 在 `landing` 写默认落点与退路；不要绕过路由表直接改 `WindowManager`
4. 在 `Outcome::open`/`open_beside` 或视图的 `handle` 发 `Op::Open`，关闭走 `back`/`close_screen`/`Op::Close(Column)`
5. 补 `routes.rs` 的落点测试与 `tests/frames/` 黄金帧，再更新本文与 [components](./components/README.md)

新增浮层不要建新屏：实现 `Overlay`，登记 `OverlayId` 与 `rank`，在 `Op::OpenOverlay` 指定宿主；请求面板由 `sync_requests` 逐 `ChatView` 开关，选择器由 `sync_picker` 按能力位与目录失效

组件提示也不要建浮层：用 `rikka_tui::tooltip` 绑定到命中区，由 `tui-ui` 的提示层统一弹收（§6.1）

让某屏支持子屏：

1. 只读屏可直接嵌；有会话或输入位的屏先放开 `Screen::is_insettable`，并把浮层、附着与媒体保活的口子补齐
2. 宿主屏在 `render` 里读 `Cx.inset_room`/`Cx.insets`，按需要让位，把槽位矩形写进 `Surface.slots`（列内坐标，名字与开合方约定）
3. 开合发 `Outcome::open_inset`/`close_inset`；会话屏的轨迹面板（`TRACE_SLOT`）是现成例子，补黄金帧与开合单测
