# 终端组件清单

本文档集列出 agent-tui 终端 UI 的全部构件：绘制原语 → 基础构件 → 文本、编辑器与输入位 → 媒体与通知 → 十个屏 → 正文行与卡片 → 浮层 → 请求面板，外加验收与新增组件落点

## 1. 分层边界

| 层 | crate | 提供 | 不提供 |
| --- | --- | --- | --- |
| 绘制原语 | `tui-render` | 12 种 `Node`、约束求解、`Painter`/`Frame` | 业务语义、终端字节 |
| 媒体层 | `tui-media` | 图片解析与资产、公式/Mermaid 引擎、`Artwork` | 终端协议、线程编排 |
| 工作中枢 | `tui-work` | 键控作业板与线程组：同组合并、取消、有界 worker、panic 兜底 | 业务语义、结果落地 |
| 文件层 | `tui-fs` | 目录读取、路径换算、根入口、git 状态快照 | 线程编排、界面状态 |
| 产品组件 | `tui-ui` | 屏幕、窗口、正文行、输入与状态构件 | 直接写 `Canvas` |
| 终端后端 | `tui-terminal` | `TerminalSession`、能力、输入泵、OSC、剪贴板、图片协议 | 组件或布局类型 |

`ImageProtocol` 定义在 `tui-render`，`tui-terminal` 只消费 `Canvas`/`Frame` 并产出 `InputEvent`；全部组件经 `Renderer::render` 汇成一帧

产品组件分两层：组件层在 `crates/rikka-tui`（下称 L2），拼装层在 `crates/ui`（下称 L3）。除 `focus`、`media`、正文媒体行三处留在 `tui-ui`，基础构件都在 `crates/rikka-tui/src/`；L2 只依赖 `core`/`render`/`input`，L3 是唯一保留 `Painter` 路径的地方（见 [transcript.md](./transcript.md)）

## 2. 文档写法约定

本组文档按「一层一篇、一构件一块」组织：每个构件只在一处定义，讲清**定位 → 组成 → 行为 → 关联**；跨文档的机制只给链接。原文按文件排成的大宽表拆成逐构件小节，长段规则拆成条目

### 2.1 规范用语

| 用语 | 含义 |
| --- | --- |
| **必须** / **不得** | 硬约束；偏离即缺陷或验收失败 |
| **应** | 正常实现都应做到；偏离需说明理由 |
| **可以** | 可选；省略不影响正确性 |

### 2.2 构件块

````text
### 名称（`文件路径`）

**定位**   一句话职责与所在层
**组成**   关键类型、函数或常量
**行为**   条目：布局规则、交互边界、数值上限
**关联**   依赖或延伸阅读的文档
````

- 屏用「定位 / 构件 / 版面 / 交互 / 约束」，浮层用「构件 / 内容 / 约束」
- 路径写相对 crate 根的短路径（如 `rikka-tui/src/field.rs`、`ui/src/screens/chat/`），完整路径见第 4 节速查表
- 数值上限（行数、字节、毫秒、列宽）一律写具体数字，不写「若干」「一定」

## 3. 模块地图

| 文档 | 内容 |
| --- | --- |
| [render.md](./render.md) | 绘制原语：12 种 `Node`、配套值类型、`Frame`/`Painter`、`floor_boundary`、组件层与绘制原语的衔接 |
| [primitives.md](./primitives.md) | 基础构件：`node`/`button`/`text`/`tree`/`layout`/`list`/`select`/`entry`/`section`/`chip`/`spinner`/`theme`/`tooltip` |
| [markdown.md](./markdown.md) | 流式 Markdown 与代码高亮：`MarkdownBlock`、`render_markdown`、`Language`/`spans`/`SpanCursor`/`split_lines` |
| [editor.md](./editor.md) | 编辑器：`Editor`、原子、撤销与 kill ring；Vim 输入层 `VimState` |
| [field.md](./field.md) | 输入位与焦点：`FieldSpec`/`FieldWindow`/`FieldScroll`、`SearchField`、`FieldHost`、`TextFocus` |
| [input.md](./input.md) | 输入分派、选区与对外接口：`input/*`、`api`、`i18n`、`command`、`state`、Vim 截层、拖选、`pub use` |
| [media.md](./media.md) | 媒体系统与通知：`MediaStore`、`artwork_node`/`halfblock_node`/`placeholder_box`、`NotificationSystem` |
| [screens.md](./screens.md) | 十个屏与公共版面机制：引导、落地页、对话、会话管理、文件树、轨迹、供应商管理、设置/帮助/诊断 |
| [transcript.md](./transcript.md) | 正文行模型：行源与重建、行类别、竖线与聚焦、提示行、卡片底色、展开收起锚定 |
| [transcript-cards.md](./transcript-cards.md) | 正文卡片：工具卡、思考块、子代理树、宿主卡、文件正文与 diff 展开 |
| [overlays.md](./overlays.md) | 浮层机制：`Overlay` 策略、`outside()`、`Stack`、焦点、外壳三段、`compose_stack`、锚点、`surface` |
| [overlay-kinds.md](./overlay-kinds.md) | 15 种窗口：补全、历史、技能、分支、回退、全屏草稿、图片、确认、目标、挂起、退出、选择器、文件选择器、启动组选择器、速查 |
| [request-panel.md](./request-panel.md) | 请求面板与表单校验、裸 `Ctrl+C` |

## 4. 阅读路线与文件速查

- **新增一个屏**：screens.md 公共机制 → 同文件挑一个最接近的屏 → overlays.md（要浮层时）→ input.md（键位与动作）→ README 第 6 节
- **改正文卡片**：transcript.md（行模型与折叠键）→ transcript-cards.md（卡片两态）
- **调浮层**：overlays.md → overlay-kinds.md 对应条目
- **改输入或键位**：field.md → input.md → editor.md（Vim）

| 路径 | 构件 | 文档 |
| --- | --- | --- |
| `render/src/widget/mod.rs`、`render/src/layout.rs` | `Node` 分发与测量 | [render.md](./render.md) |
| `rikka-tui/src/node.rs` | `fill`/`hit`/`patch`/`text`/`layers` | [primitives.md](./primitives.md) |
| `rikka-tui/src/button.rs` | `Button`、`ButtonNode`、`RowNode` | [primitives.md](./primitives.md) |
| `rikka-tui/src/text.rs` | `width`/`truncate`/`clock` | [primitives.md](./primitives.md) |
| `rikka-tui/src/tree.rs` | `guide`、`trunk`、`width` | [primitives.md](./primitives.md) |
| `ui/src/layout.rs` | `content_rect`、`PAGE_X/Y`、`GUTTER_*` | [primitives.md](./primitives.md) |
| `rikka-tui/src/list.rs` | `ListCursor`、`ClickEntry` | [primitives.md](./primitives.md) |
| `rikka-tui/src/select.rs` | `SelectRow` | [primitives.md](./primitives.md) |
| `rikka-tui/src/entry.rs` | `TwoLine`、`Choice`、`Tick` | [primitives.md](./primitives.md) |
| `rikka-tui/src/section.rs` | `Section`、`head`、`line` | [primitives.md](./primitives.md) |
| `rikka-tui/src/chip.rs` | `Chip`、`group` | [primitives.md](./primitives.md) |
| `rikka-tui/src/spinner.rs` | `PERIOD_MS`、`index`、`glyph` | [primitives.md](./primitives.md) |
| `rikka-tui/src/theme.rs` | `Theme`、`ThemeChoice`、`ThemeFile` | [primitives.md](./primitives.md) |
| `rikka-tui/src/tooltip.rs`、`ui/src/tooltip.rs` | `Trigger`、`Tooltip`、`place`；层合成与弹收 | [primitives.md](./primitives.md) |
| `rikka-tui/src/markdown.rs` | `MarkdownBlock`、`render_markdown` | [markdown.md](./markdown.md) |
| `rikka-tui/src/highlight/` | `Language`、`spans`、`SpanCursor` | [markdown.md](./markdown.md) |
| `rikka-tui/src/editor/` | `Editor`、`EditCommand`、`Atom` | [editor.md](./editor.md) |
| `rikka-tui/src/editor/vim.rs` | `VimState`、`vim_key` | [editor.md](./editor.md) |
| `rikka-tui/src/field.rs` | `FieldSpec`、`FieldWindow` | [field.md](./field.md) |
| `rikka-tui/src/search.rs` | `SearchField` | [field.md](./field.md) |
| `ui/src/focus.rs` | `TextFocus`、`FocusEdit`、`ViewRoute` | [field.md](./field.md) |
| `ui/src/input/host.rs` | `FieldHost` | [field.md](./field.md) |
| `ui/src/input/` | `apply_edit`、`chat`/`hit`/`keys`/`scroll` | [input.md](./input.md) |
| `ui/src/api.rs`、`i18n.rs`、`command.rs`、`view/mod.rs`、`lib.rs`、`state.rs` | 对外接口与状态 | [input.md](./input.md) |
| `ui/src/media/` | `MediaStore`、`MediaMode`、`EncodeState` | [media.md](./media.md) |
| `rikka-tui/src/notification.rs` | `NotificationSystem` | [media.md](./media.md) |
| `ui/src/view/mod.rs`、`route.rs` | `RowsKey`、`Surface`、`RouteInfo` | [screens.md](./screens.md) |
| `ui/src/screens/guide/` | `GuideView`（空引导屏） | [screens.md](./screens.md) |
| `ui/src/screens/launchpad/` | `LaunchpadView`、`LaunchpadNode` | [screens.md](./screens.md) |
| `ui/src/screens/chat/view.rs`、`layout.rs` | 状态行、`solve_chat` | [screens.md](./screens.md) |
| `ui/src/screens/chat/transcript/row.rs` | `Row`、`MediaRow` | [transcript.md](./transcript.md) |
| `ui/src/cards/` | 各条目行、提示行与卡片（`card.rs`/`call.rs`/`tool.rs`/`note.rs` 等） | [transcript.md](./transcript.md)、[transcript-cards.md](./transcript-cards.md) |
| `ui/src/screens/sessions/` | `SessionsView`、`BodySpec` | [screens.md](./screens.md) |
| `ui/src/screens/files/view.rs` | `FilesView`、`FilesRow` | [screens.md](./screens.md) |
| `ui/src/screens/trajectory/` | `TrajectoryView`、`Lanes` | [screens.md](./screens.md) |
| `ui/src/screens/providers/` | `ProvidersView`、`card.rs`、`panels.rs` | [screens.md](./screens.md) |
| `ui/src/screens/pages/` | `SettingsView`、`PageState` | [screens.md](./screens.md) |
| `rikka-tui/src/surface/geometry.rs`、`surface/shell.rs` | `place`、`Shell`、`decor` | [overlays.md](./overlays.md) |
| `ui/src/popups/` 各子模块 | 各 `Overlay` 实现 | [overlay-kinds.md](./overlay-kinds.md) |
| `ui/src/screens/chat/request/` | `RequestPanel` | [request-panel.md](./request-panel.md) |

## 5. 验收

`app/src/bin/render-gallery.rs` 是绘制原语的交互验收面，九页覆盖全部原语类型、代码分词、提示面板与分区/标签组件

| 键 | 页标题 | 展示 |
| --- | --- | --- |
| `1` | `text & wrap` | 三种换行、CJK/emoji、多 span 样式 |
| `2` | `blocks & borders` | 单线/双线/圆角边框、标题、内边距 |
| `3` | `list & table` | 200 项列表选中态、多列表头与分隔线 |
| `4` | `hit & cursor` | 自定义叶子、命中区与阻断、z 序、光标形状 |
| `5` | `image placeholder` | 两个 `ImageNode` 占位与 alt |
| `6` | `10 万行 transcript` | `VirtualNode` 只画可见窗口的帧耗时 |
| `7` | `syntax highlight` | 八种语言各一段加未知语言对照，与卡片共用同一套分词 |
| `8` | `tooltip panels` | 悬浮/点击两种绑定的面板样子、上下翻转与可点内容 |
| `9` | `section & chip` | 分区头（标签 + 计数 + 填充线）与右对齐的一组状态标签 |

- 翻页与操作：`j`/`k`/`PageUp`/`PageDown`/`Home`/`End` 滚动，`s` 贴底，`r` 重置，`q` 退出
- `--smoke` 无头遍历九页并断言命中、图像、代码分词、提示面板与虚拟行数
- `--bench` 只测第六页 40 次滚动，release 断言 `p95 <= 16ms`、`first <= 100ms`
- 黄金帧分两层：`render/tests/frames.rs` 覆盖 12 种节点，`ui/tests/frames/` 覆盖屏幕、浮层、正文行、媒体块与选择器；新增组件需补对应层断言

## 6. 新增组件落点

| 意图 | 落点 |
| --- | --- |
| 通用绘制能力 | `render`：加 `Node` 变体 + `measure_node` 分支 + `widget/` 绘制；自测量在 L2 写 `CustomPaint` |
| 屏内新元素 | `rikka_tui::node` 的 `fill`/`hit`/`text`/`layers` 拼；长列表用 `VirtualSource`；屏里不写 `Painter` |
| 新的可选列表 | 选中项 `list::ListCursor`，行 `select::SelectRow`，窗口起点 `ListCursor::start`（无游标用 `list::window_start`），不再手写 `selected`、`●/○` 与截断 |
| 交互状态 | `ui` 的 `UiState` 或对应窗口状态，动作经 `UiAction` 回给 app |
