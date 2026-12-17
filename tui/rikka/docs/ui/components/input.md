# 输入分派、选区与对外接口

`tui-ui` 的入口面：输入如何分派到屏与编辑器、Vim 在哪一层截流、选区与贴边拖选怎么算、crate 对外只暴露什么

## 1. 文件与构件

### `ui/src/screens/chat/input/`

**定位** 对话屏事件分派与命中

**组成** `chat`/`hit`/`keys`/`scroll`/`attach` 各自 `impl ChatView`，子模块入口 `mod.rs`

**行为** 对话屏动作、命中前缀、键位与发送、滚轮与正文 / 输入位的贴边拖选；分派见 [window-model.md](../window-model.md) §5

### `ui/src/input/edit.rs`

**定位** 效果落到编辑器

**组成** `apply_edit`、`CaretTarget`、`cut_text`

**行为** `Action::Edit`、裸按键、粘贴与落点；剪切交宿主写剪贴板

### `ui/src/api.rs`

**定位** `impl Ui` 通知方法

**行为** app → UI 只改表现状态，不产 `UiAction`

### `ui/src/i18n.rs`

**定位** 中英文案与运行时切换

**组成** `Lang`、`t`/`t_in`/`fill`/`tf`

### `ui/src/command.rs`

**定位** 保留命令与跨屏导航

**组成** `reserved_command`、`global_navigation`

### `ui/src/view/mod.rs`

**定位** 输入位选区几何

**组成** `selection_spans`

**行为** 与正文共用 `TextRegion::spans_for`

### `ui/src/lib.rs`

**定位** 对外门面

**组成** `Ui`、`Screen`、`UiAction`、`RouteInfo`、`Outcome`、`WindowId`

### `ui/src/state.rs`

**定位** 表现状态

**组成** `UiState`

**行为** 按用途分八组，仅 crate 内可见

## 2. 编辑键位

- 编辑键位归 `EDITOR` 上下文，排在屏之后、`GLOBAL` 之前
- 屏自己的 Tab、Enter 优先，方向键、Shift 扩选、退格才落到编辑器
- `RouteInfo::edit_keys` 决定是否生效，`RouteContext::editing` 决定 Shift 是否让出正文选区
- 有窗口时从栈顶 `TextSlot` 推导；请求面板在视图里，按 `ChatView::route()` 回答
- 有键位表的宿主收 `Action::Edit`，没有的（`Bool`/`Select`、审批反馈、会话搜索）收裸按键；两者在 `apply_edit` 换算成同一个 `EditCommand`

## 3. Vim 输入截层

- Vim 输入在 `Ui::dispatch` 里先于根命令截一层：`Effect::Key`、`Action::Escape` 与普通模式下的 `ToggleReplace` 经 `FocusEdit::VimKey`/`VimEscape`/`VimInsert` 落到当前输入位
- 只对提示词草稿启用（对话、落地页、全屏草稿）；搜索、重命名、请求面板与文件路径保持原编辑器
- 草稿在正文前标出当前模式，六列定宽，切模式正文不跳（渲染见 [field.md](./field.md)）
- 普通 / 可视模式的字母、符号、数字归 Vim；Enter 仍发送、Tab 仍排队、BackTab 仍切 agent、方向键 / 退格 / Delete 仍走原编辑键
- 开启后从普通模式开始，`i`/`a`/`I`/`A`/`o`/`O` 进插入；插入 `Esc` 只回普通并左移一格，普通模式无待决命令时 `Esc` 继续走清草稿 / 返回 / 关浮层
- 空草稿的 `/` 按字面插入，之后整行不再拦截，Normal 下可直接敲 `/vim` 等斜杠命令
- `/vim [on|off]` 与 `[ui] vim` 两处共用 `UiAction::SetVim`；开关也可在 `[keys]` 绑定 `toggle_vim`

## 4. 选区与贴边拖选

- 草稿选区与正文选区只在区间来源不同：前者是 `Editor::selection()` 单区间，后者是 `TextSelection` 跨 region；矩形都出自 `TextRegion::spans_for`，由 app 主循环统一 `Frame::highlight`
- 正文的贴边拖选也走 50 ms 一行，但分三层：
  1. 输入层用 `TextMap::surface_bounds` 判指针是否越出选区 surface，只发 `SelectionDrag`
  2. `ChatView` 按 `at_top`/`at_bottom` 决定还补不补帧
  3. 滚动后的帧由 app 主循环交给 `InputRouter::extend_drag`，把焦点钉到该 surface 的首 / 末行
- 端点不能在滚动前钉：新露出来的那一行还没登记进 `TextMap`，钉了会漏掉最后一行
- 正文的包围盒只按有文本的 region 算：媒体行不登记 region，空白行是空文本，两者都不计入，拖到它们之外就算贴边，正好是「拖到没有可选文字的地方就滚」
- 输入位内部的纵向滚动与越界拖选见 [field.md](./field.md)

## 5. 对外可见面

对外只有 `i18n`、`media`、`pages`、`theme`、`popup` 五组 `pub use` 加 `Ui`/`Screen`/`UiAction`/`Outcome`/`WindowId`/`RouteInfo`，其余 crate 内可见
