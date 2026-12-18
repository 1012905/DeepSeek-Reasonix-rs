# 正文行模型

对话正文由 `TranscriptRows` 这一个 `VirtualSource` 出：行怎么分类、用户与模型怎么分段聚焦、提示行与卡片底色怎么铺、展开收起怎么保持视口

## 1. 行源与重建

**定位** 正文行的虚拟列表与重建判据

**组成** `TranscriptRows`（实现 `VirtualSource`）、`HoverRows`、`RowBuilder`、`TranscriptItem`、`build_rows`、`MessageBar`

**行为**

- `TranscriptRows` 实现 `VirtualSource`，绘制时由 `HoverRows` 注入当帧悬停 id
- `RowBuilder` 按 `TranscriptItem` 摆行
- `build_rows` 复用已完成回合、只重建脏回合

## 2. 行类别

- **结构行**：`header` 名片（头像、标题、会话 / 系统 / 主机 / 终端信息与 ANSI 色板；`MediaSide` 挂图片行，无协议或窄列改文本）、`turn` 回合与逐 item、`footer` 消息组落款（组末一次；复制整组正文、分叉与回退锚组内用户回合、用量组内求和、时刻取组末；图标按钮经 `icon_button`，规则见 [design-spec.md](../design-spec.md)）、失败回合错误行、空投影与历史不完整告警行
- **条目行**：`User`、`Text`、`Thinking`、`ToolCall`、`ToolResult`、`Diff`、`FileContent`、`Image`、`FileRef`、`Notice`、`Compaction`、`Request`、`HostCall`；图片 / diff / 文件正文带 `call_id` 时挂到对应 `ToolCall`，否则独立条目；`Context` 里协议说明、时间上下文与目标续跑留一行入口
- **媒体行**：`MediaRowKind::{Image, Math, Mermaid, Host, Portrait}`，加载态、失败提示与协议缺失回退；`Portrait` 由 `[ui] avatar` 下发 id，直接发预编码，按档位像素反算占格；其余媒体占格取成品 `cells`
- **无媒体回退**：行改带 `Placeholder`：图片、块公式、Mermaid 画虚线框，行内公式显源码，宿主 SVG 按文本折叠
- **细节模块**（`ui/src/cards/`）：`call`、`card`、`tool`、`diff`、`diff_split`、`file_card`、`host`、`note`、`clip`、`thinking`、`blocks`、`format`；`ui/src/diff.rs` 做 patch 解析与行色，`ui/src/file_content.rs` 做正文摘要

### `row.rs`（`ui/src/screens/chat/transcript/row.rs`）

**定位** 正文行组合：`Row`、`MediaRow`、`MediaRowKind`

**行为**

- 文本 / 按钮行委托 `rikka_tui::row::Row`，媒体行在此画
- 图片等待期画缩略占位、编码中画加载、失败画原因并塌成一行
- 这是 L3 唯一保留的 `Painter` 路径（`VirtualSource::paint` 的签名就是 `Painter`）

## 3. 竖线、分段与聚焦

- 用户消息左侧常驻 `▌` 粗竖条，模型正文与它同在 2 列缩进；用户取 `user` 紫，模型侧竖线取 `rail` 亮黄
- 模型侧按一次请求分段：该请求第一条模型条目起一条竖线，思考、工具卡、宿主卡与正文都挂在同一条上，中间空行也连着，工具结果回灌后另起一条
- 每段文本行共用 `message:{turn}:{段首条目下标}` 命中区，单击任意一行把该段设为聚焦（图片行保留预览命中区）
- 思考 / 工具 / 宿主卡的展开区也同时设焦点
- `MessageBar` 挂在行上，聚焦键按帧传入，换焦点不重建行；聚焦只影响竖线，不改内容
- 技能触发的用户消息在任务正文前画 `@skill:<名称>` 强调色整枚（`accent`），与正文同段排布，空任务只显示该枚；换行不拆开、正文拖选碰到整枚自动扩满（`TextNode::keep_together`）

## 4. 提示行

**定位** 一行提示（`ui/src/cards/note.rs`）

**行为**

- 缩进 2 列、前缀符号在代码里
- 折叠键统一 `note:<turn>:<item>`，展开体最多 256 行 / 32 KiB
- 通知、文件引用、请求提示、协议说明与压缩提示都走这里
- 上游原文不进折叠行，折叠行只放译文，原文由展开体铺开

## 5. 卡片底色

**定位** 组内多行的共同底色与命中边界（`ui/src/cards/card.rs` 的 `Card`）

**行为**

- 组内各行共用底色，最后一行留卡后间距；底色只铺文字行，`spacing` 不铺
- 底色与命中区左边界由 `CARD_INSET`（2 列）定，左侧竖条与页边距留卡外
- 底色分常驻与悬停两档，悬停由行的悬停身份与当帧 hover 决定；悬停身份（`Row::hover`）与点击身份分开
- 工具卡、宿主卡、思考块、代码块、diff 都用它

## 6. 展开 / 收起的锚定

- 展开 / 收起只让卡片内容在下方增减
- `VirtualState::anchor_top` 先固化视口顶端；折叠时 `anchor_row` 把滚出的首行拉回
- 重建后落到最后一屏时 `settle_bottom` 收回贴底

## 7. 关联

- 工具卡、思考块、子代理树、宿主卡、文件正文与 diff 的折叠与展开规则：[transcript-cards.md](./transcript-cards.md)
- 正文行的拖选与选区：[input.md](./input.md)
- 虚拟列表与滚动原语：[render.md](./render.md)
