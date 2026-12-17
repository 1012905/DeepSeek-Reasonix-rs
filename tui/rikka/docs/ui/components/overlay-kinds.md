# 窗口一览

15 种 `Overlay`（含 `media` 才编的图片预览）各自的内容、键位与叠放；机制、外壳与锚点见 [overlays.md](./overlays.md)

## 1. `Completion`（`CompletionOverlay`、`open_commands`）

**内容** 命令与文件补全；贴光标的候选菜单，不套标题与底栏（每多一行都从输入位上方的余量里扣）

**候选规则**

- 命令按「无前提 / 能力位 / 需要会话 / 需要能发提示词 / 目标」五档声明前提，不满足不进候选（落地页因此没有 `/compact`、`/rewind`、`/trace`；`/goal` 只留设定形态，`/rikkatui` 并进首句）
- 大小写不敏感子序列匹配，名字 / 别名前缀命中翻倍、描述兜底；有查询最多 10 条，空查询保持表顺序；保留命令别名只参与匹配，写回主名
- 技能别名不占候选行，`/name` 只能手敲直达；非空查询用 `/skill:<name>` 指路，名字从 `/skill:` 第二段选
- 技能表随宿主取：对话屏用会话目录，落地页用目录级目录（`AppState::dir_skills`）；`/skill:<name>` 在落地页先建会话再触发
- 对话屏挂会话级浮层，落地页挂屏幕级（`host=None`），共用状态与按键

## 2. `History`（`HistoryOverlay`、`open_history`）

**内容** 用户消息从 projection 逆序现算，检索与回填同源；流式期间不缓存快照

**约束** 底栏 `↑↓ 选择` 与 `↵ 回填`，上边框 `Esc` 关闭

## 3. `Skills`（`SkillsOverlay`、`open_skills`）

**内容** 裸 `/skill` 的本地列举：只读发现，不跑模型；行是「名字 · 说明」

**约束**

- 底栏 `↵ 填入` 把 `/skill:<名字>` 写回草稿，`Esc` 关闭
- 技能表随宿主取（会话或目录级目录）；进入时由 app 发一次 `skills.list`，旧列表先顶上

## 4. `Branches`（`BranchOverlay`、`BranchChoice`）

**内容** 落地页分支管理：

- 上段本地 / 远程分支（同名远程隐藏、当前 `●`、已检出标记）
- 下段随高亮分支现算目标（当前目录 / 已有 worktree / 新建）；被其他 worktree 占用的当前目录行置灰不可选

**约束**

- 目标行只写回待选，发送时才 checkout 或建 worktree，成功由 app 发 toast
- `rank 20`；Tab 两段焦点；单击分支行记录待选不关窗，双击或 `↵` 确定
- 打开时由 app 先取目录，取回再开窗

## 5. `Rewind`（`RewindOverlay`、`open_rewind`）

**内容** 带用户消息的回合按最近优先，行首是用户文本预览

**约束**

- 底栏 `↑↓ 选择`、将删除轮数并给实心 `↵ 回退`，上边框 `Esc` 关闭
- `/rewind` 选最近一轮；落款按钮预选消息组首个用户回合

## 6. `FullDraft`（`draft.rs`）

**内容** 全屏草稿，与输入卡同一套两态窗口，底边正对状态行

## 7. `Image`（`ImageOverlay`、`open_image`）

**内容** 图片预览

**约束**

- 键位（± / 方向 / reset）与滚轮缩放（每格 15%，指针下那点留在原地）
- 拖动一格换一格并贴边夹紧；按内容区比例定尺寸；状态文案居中
- placement 固定 `preview:{session}`，缩放只换载荷

## 8. `Confirm`（`ConfirmOverlay`、`handle_confirm`）

**内容** 打断 / 删除 / 分支切换确认，正文可带参数

**约束** 底栏 `↵ 确认` 为唯一实心按钮，左侧 `n 取消` 是可点按钮（`confirm:no`）；`rank 30`

## 9. `Goal`（`GoalOverlay`）

**内容** 点目标芯片弹出的只读详情：阶段、进度、目标与附注逐行列出，标签列对齐、长值折行

**约束** 点开那刻的快照；`rank 20`；Esc 或点外收起

## 10. `Suspend`（`SuspendOverlay`）

**内容** 适配器挂起：全屏加载圈 + 正文，相位跟整帧时钟走

**约束** `animating` 按加载圈周期补帧；`rank 40`；锁住全部输入，Esc / Ctrl+C / Ctrl+D 与点外都不收起

## 11. `Exit`（`ExitOverlay`）

**内容** 适配器退出请求：适配器文案 + 本地化 `↵ 退出`

**约束** `rank 50`；没有取消，只认 Enter 或点击确认按钮

## 12. `Picker`（`PickerOverlay`、`compose_picker`、`KindSpec`、`PickerRow`）

**内容** 模型 / 代理 / 思考等级三类目录共用一个窗口，每类只差遮罩、行前缀与三条文案；上边框标题只留标签，不再挂当前模型

**数据摊平**

- 目录摊平成 `PickerRow{id,label,description,provider,is_default}`
- 模型按 `provider` 分节：同一供应商收进目录里第一次出现的那一节，节内保持目录次序；没有 `provider` 的行排在最前、不出组头，`description` 仍跟在名字后
- 组头是暗色供应商名、不参与选中与点击；模型行只画名字；窗口滚进一节中间时组头吸顶（占正文一行，吸顶时窗口少一条模型）
- 等级行取当前模型 `efforts`，默认档排最前
- `description` 参与过滤，模型 id 先去掉供应商前缀，组头不参与

**版面约束**

- 组头占行，窗口按行算（滚轮脱开选中、键盘重新挂上）
- 搜索行只占一行，提示符用最淡的一档（`faint`）退到背景里，输入正文仍是原来的灰；文字铺满内宽，终端下划线用面板紫（`overlay_border`）
- 除条目外固定占 `CHROME_ROWS` 五行
- 宽 ≤70（见 [overlays.md](./overlays.md#6-合成与锚点)）

## 13. `FilePicker`（`FilePickerOverlay`、`open_file_picker`）

**内容** 目录 / 文件两模式三栏文件管理器；上边框标题只留标签，当前目录交给面包屑

**版面**

- 导航栏与搜索框：与会话屏共用 `SearchField`（`⌕` 图标 + 浅底，不做聚焦下划线）；`/` 或 Tab 进入，只过滤当前目录；点搜索框同样进聚焦并落 caret；搜索框放不下时 `/`/Tab 不进、已输入的词随框一起清掉
- 左快捷访问与磁盘；右名称 / 修改日期 / 大小列表，点列头排序，大小列默认关（`[ui.file_picker] show_size`）
- 目录恒在文件前、「..」钉首行；面包屑每段是按钮
- 左栏底部固定「系统文件选择器」按钮，点击调起宿主平台原生对话框（Windows PowerShell/WinForms、macOS osascript、Linux zenity/kdialog）；选中按当前模式直接落定并关窗、取消留窗，同一层只等一个请求
- Windows 盘符上是「此电脑」；列表行是自绘命中区

**列表态**

- 普通字符按首字母跳到下一个可见项（大小写不敏感、跳过 `..`）
- Enter 进目录、Ctrl+Enter 确认、Backspace / ← 上级、→ 进入高亮目录、Home/End 首末项
- Ctrl+L 编辑路径、Ctrl+R 刷新目录、Ctrl+H 隐藏项（默认不列隐藏项）、Ctrl+E 资源管理器定位（Windows）
- 列表态 Backspace 先清残留过滤词

**搜索态**

- 字符进过滤词；Tab/Shift+Tab 在列表与搜索框间往返（离开保留过滤词）
- ↑↓ 与翻页不移动列表，Enter 打开 / 选中，Esc 清词回列表，滚轮仍可滚
- 搜索聚焦时列表不叠悬停；点列表行退出编辑但保留过滤词

**约束**

- 目录读失败、条目截断、路径非法与系统选择器失败走右上角 toast，不占列表行，列表高度不跳；读失败时列表为空且不再叠「无匹配项」
- 浮层自报 `file-picker` 键位层，Ctrl+R 不被全局历史截走
- 等系统文件选择器返回期间不认点外收起，`Ctrl+C` 也不收起
- 结果走 `Ui::take_file_pick`
- 落地页 cwd 按钮以 `Dir` 模式打开，选中目录只作用于下一次新建

## 14. `Shortcuts`（`ShortcutsOverlay`、`shortcuts::sheet`）

**内容** F1 速查，内容按下那刻快照

**约束** `rank 25`；上边框右端 `Esc` 可点；滚动时进度 `n/总数` 跟在标题后

## 15. `Kernel`（`KernelOverlay`、`open_kernels` / `open_kernels_startup`）

**内容** 启动组选择器：`/kernel` 无参时列出 `startup.toml` 的组，选中后进确认框（不直接重启）；引导屏入口走必选模式

**版面**

- 锚点 `AboveInput`，宽 ≤70；最多 8 行可见（不足按实际条数），高 = 可见行 + 5，夹在内容区高度内
- 必选模式锚点改 `Center`，标题不带关闭按钮
- 行文本 `id · description`，无描述只写 `id`；行由 `list_body` 拼，单选 `ClickEntry::Single`

**外壳**

- 标题 `kernel.title`，上边框右端 `Esc` 关闭（必选模式没有）
- 底栏：`↑↓ 选择` 说明 + 实心主操作 `↵ 采纳`

**交互**

- `↑↓` / `PgUp` / `PgDn` 移动，Enter、点击条目或主操作按钮选定当前项：写回待选并关窗
- `Esc` 或点外收起；速查条目为 `↑↓ 移动`、`Enter 采用`、`Esc 关闭` 加 `kernel.hint` 注记（必选模式换 `kernel.startup_hint`）
- 必选模式（引导屏）不吃 `Esc`、关闭按钮与点外面，`Ctrl+C` 仍按浮层通用策略收起；选中后确认框用启动文案，取消（含 `Ctrl+C`）回到本选择器
