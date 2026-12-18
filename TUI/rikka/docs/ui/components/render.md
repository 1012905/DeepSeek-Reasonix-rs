# 绘制原语（`tui-render`）

`Node` 的 12 个变体就是原语全集，绘制分发在 `src/widget/mod.rs`，测量在 `src/layout.rs`；产品组件只通过 `Painter` 与 `CustomPaint`/`VirtualSource` 接触这一层

## 1. 节点

| 节点 | 类型与入口 | 能力 |
| --- | --- | --- |
| `Empty` | `Node::empty()` | 空白占位，分发处跳过 |
| `Text` | `TextNode` / `Node::text` / `styled_text` | 多 span 样式（按行取 span 窗口，段数不随行数放大）、三种换行、对齐、悬挂缩进、可选区、行级命中 |
| `Block` | `BlockNode` | 底色、五套边框（单/双/圆角/虚线/ASCII）、标题、内边距、单个子节点 |
| `Stack` | `StackNode` + `StackChild` | 横/纵排布、gap、四种对齐、每子项一个 `Constraint` |
| `List` | `ListNode` + `ListItem` | 行偏移、选中标记与底色、按行高换行 |
| `Table` | `TableNode` + `Column` | 列约束与对齐、表头、分隔线、单元格换行 |
| `Scroll` | `ScrollNode` + `Rc<Cell<ScrollState>>` | 视口裁剪、平移、贴底跟随，夹取结果回写宿主 |
| `Virtual` | `VirtualNode` + `Rc<dyn VirtualSource>` + `Rc<RefCell<VirtualState>>` | 懒测行高、分块 Fenwick 高度索引、只画可见窗口 |
| `Area` | `Node::Area { rect, child }` | 父矩形内绝对定位并裁剪 |
| `Layers` | `LayersNode` + `Layer` | 同点叠层、嵌套层不落进别层 z、`opaque` 遮断下层命中 |
| `Image` | `ImageNode` | 占位底色与 alt，或带 `ImageSurface` 像素、预编码载荷与质量档；`payload` 让多处共享 |
| `Custom` | `CustomPaint` | 自测量、自绘制的产品级扩展点 |

引擎另有 `RuleNode`（列分隔线），只在列分隔处使用

## 2. 配套值类型

| 类别 | 类型 |
| --- | --- |
| 布局 | `Constraint`（`Length`/`Percent`/`Fill`/`Min`/`Max`）、`Justify`、`Direction`、`Padding`、`Size`、`Rect`、`Border`/`BorderSet` |
| 文本 | `WrapMode`（`Wrap`/`NoWrap`/`Truncate`）、`Align`、`TextSpan::hit`、`TextNode::selectable`、`TextNode::hang`（续行让出的列数，宽预算同步收窄）、`WrappedText`、`TextCache`（LRU 2048 条 / 16 MiB）、`floor_boundary` |
| 样式与帧 | `Color`/`Style`/`Cell`/`Canvas`、`Snapshot`/`SnapshotRow` |
| 交互 | `HitRegion`/`HitMap`/`HitBlocker`、`HitAction`/`HitTip`、`TextRegion`/`TextMap`/`TextPoint`、`CursorRequest`/`CursorShape`/`CursorIcon`、`ImagePlacement`、`CellRect`/`PixelRect` |

### `floor_boundary`

把字节偏移退到 UTF-8 边界并夹在文本长度内；放在 `tui-render` 是因为它是 `input`、`terminal`、`ui`、`app` 共同允许依赖的唯一一层

## 3. `Frame` 出口与 `Painter`

`Frame` 出口：

- 画面：`canvas`、`snapshot`
- 命中与选区：`hits`、`texts`、`highlight`（选区叠加，避开不透明面）
- 图像：`images`、`image_payload`
- 光标：`cursor`、`set_cursor`

`Painter` 是唯一绘制写口：

| 类别 | 方法 |
| --- | --- |
| 写入 | `put_str`、`fill`、`patch_style`、`border`、`text`、`text_node` |
| 裁剪与坐标 | `with_clip`、`with_translate`、`with_z` |
| 命中与图像 | `add_hit`、`block`、`image`、`image_surface`、`image_surface_with_payload`、`image_data`、`request_cursor` |
| 缓存 | `cache` |

## 4. 组件层与绘制原语的衔接

组件通往 `tui-render` 的口子只有两类，全在 L2：

- `VirtualSource` 1 处：`TranscriptRows`（见 [transcript.md](./transcript.md)）
- `CustomPaint` 4 处：`ButtonNode`、`RowNode`、`PanelShield`、`surface::frame`

组合惯例：

- `Node::Text`/`Block`/`Stack` 是布局骨架
- `Area` + `Layers` + `Custom` 是窗口与自绘构件的固定组合
- `Node::List` 与 `Node::Table` 目前只用于画廊与 render 黄金帧（见 [README 验收](./README.md#5-验收)）

## 5. 关联

- 基础构件如何用 `node`/`button` 等叶子拼装：见 [primitives.md](./primitives.md)
- 浮层外壳 `PanelShield` 与 `surface::frame`：见 [overlays.md](./overlays.md)
- 各层职责边界：见 [README](./README.md#1-分层边界)
