# 基础构件（`rikka-tui`）

屏的拼装叶子与列表、标签、提示等通用件；除 `ui/src/layout.rs` 在拼装层，其余文件都在 `crates/rikka-tui/src/`，L2 只依赖 `core`/`render`/`input`

## 1. 拼装叶子

### `node.rs`

**定位** 屏的拼装叶子：底色块、命中块、样式补丁与钉在格子上的文本

**组成** `fill`、`hit`、`hit_action`、`hit_tooltip`、`patch`、`text`、`layers`

**行为**

- `fill` 底色块、`hit` 命中块、`patch` 只叠属性不动字形的样式补丁、`text` 钉在格子上的文本，矩形都夹在父矩形里
- `hit_tooltip` 让非按钮组件也能绑定提示
- 屏不再实现 `CustomPaint`

### `button.rs`

**定位** 可点文本、悬停底色、指针光标与提示行

**组成** `Button`、`ButtonNode`、`RowNode`、`node`/`row_node`、`Item::{Label, Button}`、`row`/`row_width`/`fit`

**行为**

- 可点文本带悬停底色与指针光标
- `RowNode` 是 ` · ` 分隔的提示行；`indent`/`trail`/`faint` 调排版
- 浮层底栏与轨迹底栏的按钮行都走 `row_node`（见 [overlay-kinds.md](./overlay-kinds.md)、[screens.md](./screens.md)）

### `text.rs`

**定位** 文本度量与截断

**组成** `width`/`truncate`/`head`/`tail`/`clock`

**行为** 显示宽度、截断与本地时刻

### `tree.rs`

**定位** 树行引导线

**组成** `guide`、`trunk`、`width`

**行为**

- 按祖先是否还有后续兄弟出 `├ ` / `└ ` / `│ `，一层两列
- `trunk` 给展开体续竖线
- 调用方按它扣列宽并配缩进；轨迹子代理行与工具卡子代理树共用

### `ui/src/layout.rs`

**定位** 六屏共用的页边距与内容区换算

**组成** `content_rect`、`PAGE_X/Y`、`GUTTER_*`

## 2. 列表与条目

### `list.rs`

**定位** 可选列表的游标、悬停与命中，只有这一份

**组成** `ListCursor`、`ClickEntry`、`shift_hover`、`window_start`、`parse_row`/`row_index`/`hover_row`/`click_row`、`find_next`/`initial_matches`

**行为**

- 选中项、悬停、窗口脱钩、命中与点击落点只有这一份
- `find_next` 从选中项之后环形找首个满足条件的行；`initial_matches` 按首字母大小写不敏感比较；两处合起来就是文件树与文件选择器共用的字母跳转

### `select.rs`

**定位** 可选列表的一行

**组成** `SelectRow`、`span`/`paint`

**行为**

- 标记前缀、按宽度截断、整行底色、命中
- 屏里多走 `span`，`paint` 只给浮层整块文本

### `entry.rs`

**定位** 列表条目：两行条目与单行勾选

**组成** `TwoLine`、`Choice`、`Tick`、`INSET`、`subtitle_room`、`description_start`

**行为**

- `TwoLine` 管两行：上行标记、主标题与右对齐尾注，下行副标题；底色与命中区铺满两行，点哪行都落在同一条上；副标题可用列数由 `subtitle_room` 给
- `Choice` 管单行勾选：`Tick::Check` 在行首画 `[x]/[ ]`（宽 4），`Tick::Mark` 无行首符号、选中时标签后紧跟 `✓`（预留 2 格）；标签后说明从 `description_start` 列起笔，右尾注与最右图标贴边，整行底色与命中
- 两处要中间省略的由调用方先处理

### 可选列表的统一交互

- 选中项是唯一确认目标（`accent_soft` 整行底，↑↓、Enter、单击都作用于它）
- 悬停只画 `theme.hover`，单击把选中挪到指针下
- 是否进入由 `ClickEntry` 决定（`Single`/`Double`）
- 滚轮只移窗口，脱钩后键盘移动重新对齐

## 3. 分区、标签与状态

### `section.rs`

**定位** 分区头

**组成** `Section`、`head`、`line`

**行为** 标签、可选计数与补到右沿的横线；`line` 供页眉与动作栏分隔

### `chip.rs`

**定位** 状态标签

**组成** `Chip`、`group`、`group_width`、`GAP`

**行为** 左右各一列底色，右对齐成组，窄到放不下时从头丢；色由调用方给，不参与交互

### `spinner.rs`

**定位** 运行指示

**组成** `PERIOD_MS`、`index`、`glyph`

**行为** 10 帧盲文、100 ms 一帧，按运行起点取相位；只给字形，补帧由画它的屏判定

### `theme.rs`

**定位** 主题

**组成** `Theme`、`ThemeChoice`、`ThemeFile`、`parse_theme_file`

**行为** 语义色板、`Style` 构造器、主题文件覆盖

## 4. 提示浮层

### `tooltip.rs`

**定位** 提示浮层的内容与摆放（层合成与弹收在 `ui/src/tooltip.rs`）

**组成** `Trigger`、`Tooltip`、`place`、`HOVER_DELAY_MS`/`MAX_WIDTH`

**行为**

- `Trigger::{Hover{delay_ms}|Click}` 绑定在命中区上（`HitRegion::tip`）
- `Tooltip::text`/`spans`/`new` 给内容工厂，合成时按当帧主题重建
- `place` 贴组件矩形、上优先翻下并夹在边界内

**关联** 层合成与弹收见 [window-model.md](../window-model.md) §6.1
