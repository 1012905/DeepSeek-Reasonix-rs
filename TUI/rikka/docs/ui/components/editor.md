# 编辑器与 Vim 输入层

输入位背后的文本编辑器：字节 caret、编辑命令、撤销与历史召回、内联原子；Vim 输入层是可选的按键解释器，挂在编辑器之上

## 1. `editor/`

**定位** 文本编辑器内核

**组成** `Editor`、`EditorSpec`、`EditCommand`、`EditMode`、`Snapshot`、`Atom`、`AtomId`、`AtomTone`

**行为**

- 字节 caret；字形 / 词 / 行移动；`extend` 扩选
- 按编辑单元合并的撤销、kill ring、插入与替换、历史召回
- 内联原子是文本区间上的旁注：
  - 显示文字直接在缓冲区，`insert_atom` 登记色调与宿主载荷
  - caret 与编辑不进区间内部，移动 / 点击 / 双击 / 退格 / Delete / kill 全按整枚
  - 撤销快照携带原子
  - `expand` 是发送侧唯一拼装入口
- 原子在输入位里的渲染（`AtomTone` 两档样式）见 [field.md](./field.md)

## 2. `editor/vim.rs`

**定位** `vim` feature 的 Vim 输入层

**组成** `VimState`、`VimMode`、`vim_key`/`vim_escape`/`vim_insert`、`set_vim_enabled`

**行为**

- 模式：Normal / Insert / Visual / VisualLine；计数、操作符与动作、文本对象、行 / 字寄存器、可视选区与插入会话撤销组
- 只接管普通 / 可视模式的裸字符
- Esc：在插入模式回普通；普通模式有待决命令时只取消
- 范围先按纯文本算，再扩到整枚原子

**关联**

- 接线（`Ui::dispatch` 截层、哪些输入位启用、`/vim` 开关）与按键边界见 [input.md](./input.md#3-vim-输入截层)
- 模式标签与 `cursor_shape` 见 [field.md](./field.md)
- 架构侧说明见 [architecture.md](../../architecture.md) §8
