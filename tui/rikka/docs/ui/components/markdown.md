# Markdown 与代码高亮

流式 Markdown 的块级渲染与行级词法着色；卡片与正文共用同一套分词，画廊第七页是它的验收面

## 1. `markdown.rs`

**定位** 流式 Markdown 渲染

**组成** `MarkdownBlock::{Text, Code, Math, Mermaid}`、`render_markdown`

**行为**

- 支持列表 / 引用 / 代码 / 公式 / Mermaid
- 列表悬挂按符号列宽：`1. ` 3 列、`• ` 2 列，嵌套再叠 2 列
- 表格带外框、表头分隔线与行间横线，按 `:---:` 对齐，超宽收窄折行
- 行内代码浅绿不铺底
- 围栏标签里的语言随 `Code` 一起交出去，供高亮模块认语言

## 2. `highlight/`

**定位** 代码分词

**组成** `Language`、`from_tag`/`from_path`、`spans`/`spans_with`/`spans_or`、`SpanCursor`、`split_lines`

**行为**

- 围栏标签与文件路径认语言
- 行级词法出覆盖全长的 `TextSpan`：关键字 / 字符串 / 注释 / 数字 / 类型 / 函数名
- 八种语言；认不得或超预算返回 `None`，调用方退回素色
- `SpanCursor` 按物理行裁；`split_lines` 一次分词后按行拆
- `spans_or` 的 `ink` 决定未归类段落的颜色（diff 用行色，见 [transcript-cards.md](./transcript-cards.md)）

**关联** 工具卡、宿主卡与 diff 展开体的着色规则见 [transcript-cards.md](./transcript-cards.md)；验收页 `7` 见 [README](./README.md#5-验收)
