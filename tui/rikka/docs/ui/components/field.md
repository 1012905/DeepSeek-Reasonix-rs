# 输入位与焦点

输入位是单行 / 多行文本的展示与编辑容器：`FieldSpec` 描述它，`FieldView`/`FieldFrame` 渲染它，`FieldWindow` 做显示与字节偏移的双向换算，`TextFocus` 回答「谁在收键盘」

## 1. `field.rs`

**定位** 输入位唯一视图

**组成** `FieldSpec`、`FieldView`、`FieldFrame`、`FieldIcon`、`FieldWindow`、`FieldScroll`、`TagTone`、`cursor_shape`

**行为**

- 视图元素：前缀、占位、单行窗口与多行软换行、两态滚动、显示映射
- `mask` 让单行正文逐字节显示 `*`（空正文仍出占位），caret 与窗口照原文偏移换算，`display` 同步掩码
- 多行路径按原子区间把正文切成交替段，`AtomTone` 映射强调 / 弱化两档样式；单行裁剪窗口不切段
- 卡片只画边框不铺底色：`Block` 会连边框格一起铺满，另层底色会在圆角外露方角
- `FieldIcon` 压左边框首行，符号右侧多铺一列盖住笔形（见 [design-spec.md](../design-spec.md)），命中 id 归宿主
- `with_mode_tag` 在提示符后挂定宽六列的模式标签，算进头部与 `FieldWindow`；`mode_tag_window` 给没有提示符的草稿取同一段头部宽度
- `cursor_shape` 优先看 Vim 模式：插入竖线，普通 / 可视块状

### 输入位视图规则

- 输入位只有一套视图：宿主把节点摆进版面、`caret` 交给 `Frame::texts`；七个输入位都走它
- `FieldWindow` 是双向换算唯一来源：`display` 给 caret 与选区，`editor` 给点击落点，都夹在窗口左界，前缀与省略号不会混进选区
- 卡片圆角边框与草稿提示符跟分屏焦点走：聚焦列边框取 `theme.focus`、提示符 `accent_bold`，非聚焦退回 `theme.border` 与 `theme.dim`；`FieldSpec::with_focus` 是唯一开关
- 草稿以 `/` 开头（命令补全的判据）时提示符换成 `⌘ `，与 `❯ ` 同为两格，切形态时正文不横跳；`⌘` 常缺字，靠后面那格空格接住回退字体溢出的笔形
- 启用 vim 的草稿在提示符后多一段模式标签（全屏草稿没有提示符，标签就是头部）：`NORMAL`/`INSERT`/`VISUAL`/`V-LINE` 四段都定宽六列（`editor.vim_*`），切模式只换字色（`warning`/`success`/`gold`）与字面，正文起点不动；标签算进头部，`FieldWindow` 与 caret 偏移一并计入，点标签落回正文首字节，失焦时与提示符一起退灰

### 纵向窗口两态（`FieldScroll`）

- 默认跟随 caret，滚轮拉走后停原处
- 打字、粘贴、落点与历史召回重新吸附，滚回底部也吸附
- 滚轮按输入卡矩形判归属：指针在卡上只滚窗口，在外才滚正文
- 拖选越过上下边界时只报方向，宿主每 50 ms 推进一行并扩选

## 2. `search.rs`

**定位** 搜索词输入位：`Editor`、显示窗口、聚焦态与整条搜索框外观归一处

**组成** `SearchField`

**行为**

- 外观：`surface_muted` 浅底、`⌕` 图标聚焦换色、三格前缀与右侧一格内边距、共享占位 `search.placeholder`
- `focus`/`unfocus`/`clear`/`leave` 管进出与清词
- `view(region, width, theme)` 画整条并记住窗口
- 会话屏与文件选择器共用；文件选择器的搜索态差异见 [overlay-kinds.md](./overlay-kinds.md)

## 3. `focus.rs`（`ui`）

**定位** 焦点归属：区域名、编辑器与显示映射的唯一来源

**组成** `TextFocus`、`FocusEdit`、`ViewRoute`、`active_text`/`edit_focus`/`route_info`

**行为**

- `text_slot` 声明文本位
- 写操作有取消选区、清空正文与 Vim 键 / 模式切换
- 「谁在收键盘」只有一份答案：`active_text` 给区域名、编辑器与显示映射
- 裸 `Ctrl+C` 语义见 [request-panel.md](./request-panel.md) 与 [architecture.md](../../architecture.md) §8、[window-model.md](../window-model.md) §8；任何窗口握键盘时都不碰底下输入位

## 4. `ui/src/input/host.rs`

**定位** 多行输入位宿主

**组成** `FieldHost`

**行为** 卡内滚动、贴边拖选、视觉行移动与每帧几何，草稿共用

## 5. 关联

- 编辑器内核与 Vim 层：[editor.md](./editor.md)
- 草稿选区与正文选区的区间来源、拖选三层：[input.md](./input.md)
