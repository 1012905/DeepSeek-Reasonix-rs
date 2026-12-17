# 媒体系统与通知

跨屏的宿主侧服务：图片 / 公式 / Mermaid 的请求队列、编码与绘制，以及右上角 toast

## 1. 媒体（`ui/src/media/`）

**定位** 媒体请求队列、LRU 成品缓存、文本 / 图形双路径、编码三态与几何

**组成** `MediaStore`、`MediaMode`、`ImageGeometry`、`EncodeState`、`artwork_node`/`halfblock_node`/`placeholder_box`

**行为**

- `MediaMode` 区分文本路径与图形路径；`EncodeState` 是编码三态（等待 / 编码中 / 失败）
- `ImageGeometry` 描述图片占格
- `artwork_node` 把 `Artwork` 出成 `TextNode`；`halfblock_node` 把 `ImageSurface` 转半块彩色文本
- `placeholder_box` 画占位框，太小时返回 `false`
- 正文媒体行的渲染（占位 / 加载 / 失败塌成一行）见 [transcript.md](./transcript.md)

**关联** 媒体层 `tui-media` 提供图片解析与资产、公式 / Mermaid 引擎与 `Artwork`；终端图片协议见 [README 分层边界](./README.md#1-分层边界)

## 2. 通知（`rikka-tui/src/notification.rs`）

**定位** 瞬时反馈唯一出口

**组成** `NotificationSystem`、`NotificationKind`

**行为**

- `NotificationKind`：`Success`/`Info`/`Error` 与文案
- 容量 3 条、新的在上，同屏 3 条圆角堆叠；成功与信息 3 s、错误 5 s
- 同文同种只刷新原条
- 卡片右对齐，60 列内截断，堆叠止于输入簇 / 底栏之上
- 挂起与退出确认期间 toast 整体不画，终端通知也由 app 抑制

**关联** 挂起 / 退出确认窗口见 [overlay-kinds.md](./overlay-kinds.md)
