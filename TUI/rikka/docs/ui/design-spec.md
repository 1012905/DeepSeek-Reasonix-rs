# UI 设计规范

## 单字形图标与悬停底色

落款里的图标按钮由 `crates/ui/src/cards/mod.rs` 的 `icon_button` 构造，输入卡左边框上的会话管理图标走 `rikka-tui/src/field.rs` 的 `FieldIcon`；底色与命中区的宽度都收在这两处，不要各处自己铺

| 场合 | 处理 | 原因 |
| --- | --- | --- |
| 落款按钮 · 符号（`⧉`、`↶` 等） | `Button::trail(1)`，右侧多占一列 | 符号常不在等宽字体的字符表里，回退字体会按比一格更宽的笔形画出来；底色只铺一格时盖不住溢出的右半边，右邻格仍是行底色 |
| 落款按钮 · ASCII（`Y`） | 不留 trail | 每个等宽字体都有这个字形，笔形落在格内，多留一列会像按钮里混进一个空格 |
| 左边框图标 · 符号（`⌸`） | 底色与命中区连右侧那列内边距，字形仍只占边框列 | 边框列不能外扩，右侧正好是卡片内边距：多铺一列盖得住溢出的笔形，又不挤正文 |
| 左边框图标 · ASCII | 只铺边框列 | 同落款按钮；多铺一列会像图标右边多一个空格 |

只往右留，不做两侧对称留白：左侧留白会让图标离命中区左沿空出一整列，看起来像按钮开头多了个空格

判断与留白都在构造处，新图标走对应入口就自动带上；不要靠注释提醒下一个人记得

验收：落款在 `crates/ui/tests/frames/footer.rs` 的 `hovering_a_footer_button_lights_it_up`，输入卡图标在 `crates/ui/tests/frames/chat/input_card.rs` 的 `hovering_the_input_card_icon_lights_up_the_overflowing_glyph`，两者都逐格断言悬停底色盖满整个命中区；新增图标时把它的 id 加进对应用例

## 轨迹类型徽章

收紧在 `crates/ui/src/screens/trajectory/lines.rs` 的 `Badge`

- 五格：前后各一格底色，中间三个大写代号；行首 4 格（第 3 格可换成状态标记），选中只靠整行 `accent_soft` 底
- 工具调用与宿主调用的状态只画行首第 3 格：`✓` 完成、`✗` 失败、`●` 运行中、`⊘` 未送达，颜色与工具卡的状态点同源；其余条目留空格
- 底色取主题语义色，映射在 `badge_for`；新增条目类型只改那里
- 用户与助手固定白字，底色按 HSL 压暗到白字可读；其余按相对亮度在白字与近黑字之间选，亮橙与亮黄自然落近黑字
- 泳道标签仍是中文，不套徽章

## 浮层外壳

中心和贴底的弹窗共用 `surface/shell.rs` 一套外壳，改这里就是改全部窗口；单窗只给标签、键位与主操作

| 部位 | 取值 | 约束 |
| --- | --- | --- |
| 面板底色 | `tool_background` | 比页面亮一档，与工具卡同层；不再与页面同色 |
| 边框 | `overlay_border` | 深色主题是深紫；确认框用 `warning` |
| 标题带 | 上边框那一行 | 左标签（`body`），右侧元信息 `faint`、`Esc` 可点 |
| 底栏 | 分隔线 + 一行 | 分隔线 `overlay_border` 横贯内宽；左侧键位、右端主操作 |
| 主操作 | `Primary::solid` | 警示色实心底（`warning`，所有窗口统一）+ 底色字；悬停时同色系提亮/压暗一档，字色与块宽不变 |

一个窗口只给一个实心按钮：不能改变状态的动作（`esc`、方向键一类）留在键位里，只有字色没有底色

主操作悬停只挪底色明度：亮于页面底色的提亮、暗于底色的压暗，仍是同一色系；块宽不变，两侧留白一起换色，字色仍是底色。验收在 `crates/ui/tests/frames/rewind.rs` 的 `hovering_the_rewind_confirm_keeps_the_solid_block_whole`

## 提示面板

组件绑定的提示浮层（`rikka_tui::tooltip`，层合成在 `tui-ui` 的 `tooltip`）

| 部位 | 取值 | 约束 |
| --- | --- | --- |
| 面板底色 | `tool_background` | 与弹窗、工具卡同层 |
| 边框 | `overlay_border` 圆角 | 与浮层外壳同族；不带标题带与底栏 |
| 内容 | 组件给的任意节点 | 纯文本按 `Wrap` 折行；外宽上限默认 60，绑定可覆盖 |
| 摆放 | 贴组件矩形 | 上优先、放不下翻下；水平左对齐并夹在帧内；与组件隔一空行 |

验收：`render-gallery` 第 8 页看面板样子与上下翻转；层合成与弹收在 `crates/ui/src/tooltip.rs` 的单测

## 语法高亮

代码文本（围栏代码块、read/write 正文、diff、轨迹屏展开体）共用一套 token 类与语义色

| 类 | 语义色 | 备注 |
| --- | --- | --- |
| 关键字 | `syntax_keyword` | 含 `true`/`None`/`null` 这类字面量 |
| 字符串 | `syntax_string` | 与 `code` 同族，比行内代码略淡 |
| 注释 | `syntax_comment` | 必须比 `muted` 更沉，不抢正文 |
| 数字 | `syntax_number` | 走 `gold` 家族 |
| 类型 | `syntax_type` | 只认内置类型表，不做"大写即类型" |
| 函数名 | `syntax_function` | 只认 `ident(`，与 `tool` 的亮橙分开 |
| 其余 | 调用方给的 `ink` | 正文用 `body`，diff 用所在行的行色 |

- 卡片底色不变：语法色只换字色，不铺底色、不加粗
- diff 里增删语义只由行号与 `+`/`-` 标记表达，正文不肯走整行压暗：真 token 换语法色，其余留在行色上
- 工具结果按 `key_field` 里的路径着色，宿主卡只给 `{`/`[` 开头的载荷按 JSON；两者都只在展开态才分词
- `[ui] syntax = "off"` 时语言线索一律丢弃，全部出口回落素色，与接入前逐字节一致
- 认不得的语言、超出预算（3000 行 / 96 KiB）的块一律素色，与接入高亮之前逐字节一致；不做"看起来像某种语言"的猜测
- 验收：`crates/ui/tests/frames/chat/content.rs` 的 `a_fenced_code_block_takes_the_syntax_colors_of_its_tag`、`file_content.rs` 的 `expanded_body_is_highlighted_by_the_file_suffix`、`diff.rs` 的 `expanded_diff_shows_hunks_numbers_and_colors`、`screens/trajectory/lines.rs` 的 `a_trajectory_diff_line_highlights_the_body_behind_its_marker`
