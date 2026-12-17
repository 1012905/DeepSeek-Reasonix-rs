# 文件索引

TermGrid 是终端 UI 设计台：在严格字符网格上绘制 TUI 设计稿，图层经合成器拍平为单元格，再由字符渲染器统一输出画布与 PNG

```text
termgrid/
	.gitignore
	AGENTS.md	# **必看规则**
	index.html
	package.json
	README.md
	tsconfig.json
	vite.config.ts
	docs/
		INDEX.md
		desktop.md	# 桌面端：Tauri 外壳、存档文件布局、平台抽象与构建
		interaction-spec.md
		plan-image-view.md	# 方案：预览出图落虚拟文件、view_image 按需查看
		plan-ai-chat-persistence.md	# 方案：AI 会话历史、用量与虚拟文件落本机存档
		requirements.md
	src/
		main.tsx	# 启动顺序：先备好平台存档，再动态导入编辑器与 AI 会话组，恢复聊天后等字体挂载
		platform/
			index.ts	# 平台门面：isDesktop 判定、boot、存档 / 导出 / 打开 / 剪贴板的转发
			types.ts	# 平台契约：Storage（同步读 + 排队落盘）、ExportFile、OpenedFile
			web.ts	# 浏览器实现：localStorage 存档、链接下载、input 选文件、navigator.clipboard
			desktop.ts	# 桌面实现：appData 存档缓存与异步落盘（含 ai-chat / ai-files-session 映射）、保存框 / 目录导出、Rust 命令写盘、剪贴板插件、收进托盘与托盘退出前落盘
		themes.ts	# 终端主题、画布主题与默认前景求值、256 色板推导与亮度判断；HEX / RGB 转换基于 colord
		types.ts	# 文档模型、三态样式、样式字段常量、图层联合类型、文本新建预设、工具 / 画笔 / 填充笔 / 阴影笔类型
		term/
			buffer.ts	# 单元格求值、宽字符续格只占一列与空数据标志，按行带产出渲染用的 Grid
			glyphs.ts	# 框线 / 块元素 / 盲文 / Powerline 程序化绘制，含 1/4 块补字
			fonts.ts	# 终端字体：从 CDN 注入 Maple Mono CN 的切片 @font-face，启动前等核心字重与首屏子集，超时或失败就撤掉退回本机字体
			metrics.ts	# 字体栈、cell 度量（宽取字体步进、高固定为宽的两倍）与字符宽度判定
			renderer.ts	# 按行带绘制：底色、文字、下划线与边框属性、空数据标记、网格与扫描线
		core/
			blocks.ts	# 块字形 4×4 覆盖：字形反解、并集合并、象限族判定与无字形回退
			shape.ts	# 三种图形掩码、八邻域边框环与臂位、三角收分、填充与宽字符平铺
			line.ts	# 线图层几何：种类常量与标签、取格直线、折线并集、二次贝塞尔采样、包围盒缩放与字符平铺
			stroke.ts	# 六套完整臂位字形表、按形状过滤线型与文案
			composite.ts	# 逐属性合成、整份样式引用校正、图形掩码描边与填充、线路径平铺、包围盒与可交互包围盒、内容命中判定（锁定子树透明）、组件裁剪、栅格化与选区快照；按行带只合成带内
			export.ts	# PNG 渲染成 Blob、项目 JSON 导出，落盘交给平台层
			geometry.ts	# 字体度量缓存、字素簇切分与字符清理、矩形运算
			text.ts	# 按字素簇折行、对齐排版与文本包围盒
			artFont.ts	# 5×7 ASCII 点阵、按墨迹裁字宽与缺字回退
			artText.ts	# 艺术字排版：块字 / 阴影 / 立体、盒宽折行与对齐、填充、包围盒与样张
		editor/
			App.tsx	# 编辑器装配根：顶栏、左栏图层、左右栏拖宽与显隐、右栏「样式」置顶与贴底段组、脏区保存、关窗前 AI 会话 flush
			toolMeta.ts	# 工具图标、名称与快捷键，工具栏 / 选项栏 / 状态栏与快捷键表共用；图形与线图标跟随当前种类，直线用两端带点的线段图标
			keys/
				shortcuts.ts	# 快捷键唯一表：id、分组、组合、展示写法与作用域，含组合匹配与输入焦点判定
				Kbd.tsx	# 按 id 渲染按键文案，菜单与帮助面板共用
				appBindings.ts	# id 到动作的映射（编译期完备）与全局 keydown 分派
				clipboardGate.ts	# 剪贴板认领判据：应用焦点、输入控件、文字选区、对象选区与浮层
				clipboard.ts	# 原生 copy / cut / paste 接线、让位判定与系统剪贴板写入
			model/
				color.ts	# 颜色数学：保留浮点 RGB → HSV 以避免取色器精度损失，HSV → HEX 与 HEX 归一基于 colord
				brush.ts	# 自定义画笔整格档位 1~5、吸附、方笔落格矩形与画布内裁切
				fillPen.ts	# 填充笔八档字形、级别、方向、四象限、方笔矩形与 fillStamp
				shade.ts	# 阴影笔四种整格字形、默认档、验形吸附与密度标签
				grid.ts	# 单元格几何：矩形规范化、缩放夹取、橡皮取反
				handles.ts	# 手柄位置、缩放矩形与移动夹取；小选区悬挂移动手柄与翻转；单行 / 单列按轴取手柄
				lineSnap.ts	# 直线 Shift 吸附与画布边缘夹取
				tree.ts	# 图层树：查找、组上下文、子树包围盒、组合 / 合并计划、组合归一化与重排辅助
				regionStyle.ts	# 样式聚合：选区与栅格图层的一致值与多值字段
				shapeRect.ts	# 圆 / 三角的 Shift 吸附：按字符格 2:1 展开并夹在画布内
			store/
				index.ts	# 组合各 slice、载入偏好、导出 useEditor 与只读选择器
				types.ts	# 状态与动作接口、界面偏好字段、侧栏宽度常量、置空值
				runtime.ts	# nanoid 统一 uid、克隆、图层工厂、几何偏移、剪贴板与副作用定时器、结构共享快照与待画区域
				selectors.ts	# activeCanvasOf、fontSizeOf、activeLayerOf 等只读查询
				persistence.ts	# 项目与组件的读写、存档与导入的统一校正：尺寸夹取、逐格 / 线点校验、坏图层与坏组件丢弃
				clipboardPayload.ts	# 剪贴板载荷编解码：图层树 / 选区格子、格式版本、可读文本与校验
				prefs.ts	# 界面偏好：默认值、逐字段校验、快照与读写
				presets.ts	# 项目预设库：纯列表操作与 slice 动作，收录 / 去重 / 固定 / 锁定 / 命名 / 排序 / 满额淘汰
				presetSync.ts	# 预设引用同步：改条目后改写项目、偏好与剪贴板里的所有引用，撤销后重新对齐
				presetColors.ts	# 预设颜色选中判定：按槽值 presetId 与条目值匹配
				presetStyles.ts	# 预设样式选中判定与合成分辨：按槽值 presetId 与条目值匹配
				view.ts	# 工具、画笔 / 填充笔 / 阴影笔、图形与线条种类、视图开关、栏开合与对话框偏好
				history.ts	# 撤销栈：begin / commit / abort / revert / undo / redo / save，栈深按画布容量收敛
				project.ts	# 项目名、画布增删改与逐画布主题 / 默认前景、载入与重置
				components.ts	# 组件库：选中存为组、插入与删除
				layers/
					index.ts	# 图层动作组合：生命周期、层级排序与样式补丁
					keys.ts	# 三组动作的键分组
					lifecycle.ts	# 增删、复制、组合、栅格化、显隐锁定、重命名与线图层创建
					order.ts	# 层级调整与拖拽落点
					style.ts	# 图层字段与样式补丁、栅格聚合样式
				transform.ts	# 图层几何：位置尺寸、线点包围盒缩放、拖拽落点与微调
				selection.ts	# 选择集、组上下文、区域选区与层级剪贴板
				paint.ts	# 画笔分自定义 / 填充 / 阴影三条落笔路径、橡皮、吸管、区域内容与选区样式
				text.ts	# 文本图层的编辑态、艺术字参数补丁、终端字 / 艺术字互转与内容聚焦
			api/
				types.ts	# 对外类型：项目 / 画布 / 图层 / 单元格 / 预览图与写入 spec 与限制
				schema.ts	# zod 输入校验：颜色、样式、图层 spec / patch 与批量形状
				core.ts	# DesignHost（含图片写入）、DesignError 错误码、颜色 / 样式转换、查找与批量限制
				define.ts	# DesignMethod、defineMethod 与方法参数校验
				registry.ts	# 按域汇总方法，唯一事实源
				serialize.ts	# 图层树 / 图层详情 / 画布摘要与组件摘要
				index.ts	# createDesignApi 同步门面与对外类型出口
				code-api.ts	# 由 registry 生成 termgrid 命名空间，方法全名与 registry 一致
				store-host.ts	# 编辑器 store 的 DesignHost 适配：文档写入、选区修正与撤销边界
				transaction.ts	# 程序事务桥：run_code / run 非嵌套调用开关事务，turnend 兜底
				methods/
					project.ts	# 项目与主题读取、重命名
					canvas.ts	# 画布读取、创建、更新、删除与激活
					layer.ts	# 图层读取、创建、批量修改、删除、移动、平移、组合、解组、复制、栅格化与合并
					cell.ts	# 栅格逐格读取、写入、填充与擦除
					preview.ts	# 字符网格预览、列标尺 / 行号与样式区间；出图写进虚拟文件并返回文件名
					component.ts	# 组件列表、保存、插入与删除
					selection.ts	# 选择读取与设置
			ai/
				AiPanel.tsx	# AI 设计栏：全窗高、占位、左缘拖宽、直挂 ChatPanel workspace 多会话
				agent.ts	# AI 会话组：每会话独立 Agent、共享宿主与 worker、按会话 id 绑定虚拟文件、恢复消息与用量、关闭会话清文件、预览图落盘、事务与设置
				chat-storage.ts	# 聊天存档适配：桌面接平台文件，浏览器接 IndexedDB，索引缺失按会话记录重建
				files.ts	# 虚拟文件存档适配：按会话 id key 隔离、文本与图片分计量，读坏当空表，写失败记为自动保存失败
				images.ts	# 预览图落盘：preview-N.png 递增命名，超限转成 DesignError
			instance.ts	# AI 会话组模块单例：启动时先 hydrate 会话存档，面板与右键引用共用同一 workspace，关窗前 flush；恢复失败在状态栏常驻提示并保留原存档
				prompt.ts	# 提示词装配与每轮项目摘要
				prompts/
					system.md	# 系统提示词正文：角色、网格与图层模型、写入语义、原则、工作流、预览与约束，构建时经 ?raw 内联
				reference.ts	# 图层 / 画布引用文本：身份、位置与关键字段，多选截断
				settings.ts	# 模型设置与密钥的本地持久化
				share.ts	# 右键添加到会话：拼引用、追加当前会话草稿并展开 AI 栏
			stage/
				Stage.tsx	# 舞台容器、绘制时机、视口手势、小选区悬挂手柄与线草稿的 Esc / Enter / Backspace 收尾
				pointer.ts	# 指针状态机：按下判定（选中框外扩与悬挂移动手柄）、拖拽应用、抬起入栈；填充笔锁定方向、笔画首帧预览与跨格收边，阴影笔沿路径铺同字形；画笔与橡皮的落格预览在悬停与拖动中都随指针；直线拖拽与折线 / 贝塞尔点击链
				lineDraft.ts	# 线草稿：预览数据、收尾落层与取消
				hit.ts	# 命中测试（组与组内按未锁定内容、锁定成员穿透）、可交互包围盒外扩、悬挂移动手柄、组上下文命中、单元格换算与光标
				viewport.ts	# 缩放、居中、适配与空格 / 中键平移
				TextEditor.tsx	# 终端文本就地输入层：透明字形叠在画布排版上，折行 / 对齐 / 光标按格；艺术字不挂这一层
				scene.ts	# 主画布与覆盖层绘制、标尺；悬挂移动手柄、自定义方笔、填充笔 1/8 与阴影笔幽灵预览，线草稿的线段 / 控制柄 / 落点预览
			ui/	# 原语：只吃 props，不读 store
				index.ts	# 原语出口，controls 与 overlays 取原语
				IconButton.tsx	# 图标按钮
				Modal.tsx	# 对话框壳：遮罩、标题栏、正文与底栏，Esc 与点遮罩关闭，正文 autoFocus 不被抢
				ConfirmDialog.tsx	# 确认框：取消在前、确认在后，破坏性动作走红按钮
				DockTabs.tsx	# 停靠页签与内容区
				ToolMenu.tsx	# 通用锚定浮层：下方 / 侧边定位、跟随滚动、外部点击、Esc 与嵌套浮层保留；根类名可换
				AutoTextarea.tsx	# 内容框原语：按实际行数撑高，1 行起步、3 行封顶，超出框内滚动
				CellPreview.tsx	# 单元格预览原语：cells + 字号 → 度量 / 求值 / 终端渲染，属性 / 图形预览共用
				NibGlyph.tsx	# 笔头小样：方笔 N×N 小格，高 / 宽 / 象限取代表字形，主题由 props 传入
				ShadeSwatch.tsx	# 阴影字小样：按主题求值前景与格底色，摘要与字形磁贴共用
				PresetTiles.tsx	# 预设条目：取色器走磁贴、样式走胶囊，列表渲染、就地改名与自定义位
				usePresetDrag.ts	# 预设条目拖拽：4px 起拖、指针捕获、落点左右判定与点击抑制
				PresetTileMenu.tsx	# 预设条目右键菜单：贴边定位、外部点击 / 滚动 / Esc 关闭
			controls/	# 编辑器控件：读 store、组合 ui
				index.ts	# 唯一控件出口，含原语再导出
				Section.tsx	# 段容器：可收起、顶边可拖，段高由 store 记
				PaneResizer.tsx	# 段顶边拖拽：只改本段高度，双击复位与键盘微调
				SidebarResizer.tsx	# 侧栏拖宽与贴边手柄：共享宽度常量、拖拽收起 / 展开、双击复位与键盘微调
				NumberField.tsx	# 数字输入：聚焦开一笔撤销，失焦提交或丢弃
				ColorField.tsx	# 单色值：色块 + 当前值，留空跟随主题 / 跟随填充；compact 只留标签与色块，具体色旁给复位图标；开合交给 useColorPicker
				ColorRow.tsx	# 颜色槽三态 + 色块开取色器，颜色引用随槽值；开合交给 useColorPicker
				TextFaceField.tsx	# 字体样式入口：样式名 + 真实艺术字样张 + 浮层开合
				rows.tsx	# StyleRow 与 Tri 三态按钮
				color/
					index.ts	# 取色入口，只导出 useColorPicker
					ColorPicker.tsx	# 取色浮层壳：开合、写回预设项、三分区切换；定位与关闭交给 ToolMenu
					CustomTab.tsx	# 自定义分区：色域面、色相条、HEX / RGB 输入
					Swatches.tsx	# 16 色与 256 色色板
					PresetSection.tsx	# 预设颜色分区：磁贴排序 / 固定 / 锁定 / 删除
					slot.ts	# 槽值到分区 / 键的换算
					useColorPicker.tsx	# 色块 + 取色器的唯一接线：锚点、开合与浮层
				style/
					index.ts	# 样式控件出口
					StyleField.tsx	# 整份样式：字符槽 + 属性槽（CellStyle），预设引用随值，支持多值显示
					AttrField.tsx	# 属性编辑器：预设样式、前景 / 背景常显、「风格属性」折叠行与属性卡片入口，改属性按槽值引用写回
					AttrCards.tsx	# 11 个属性卡片格：整卡三态、常显 A 预览与多选型右键浮层
					AttrFlyout.tsx	# 多选型属性浮层：变体 chips，选中即收起
					AttrPreview.tsx	# 单属性示例预览：拼一格 A 交给 CellPreview
					CharField.tsx	# 字符槽：不设 / 空格 / 输入与分类取字
					CharPicker.tsx	# 分类取字：按分类挑字符写入当前字符槽
					ShapeSwatch.tsx	# 边框 / 填充预览样张：按形状种类拼迷你字形交给 CellPreview
					PresetStyles.tsx	# 预设样式胶囊：A 预览与名字同行、改名、按槽值引用选中写回、锁定、自定义状态位、固定与拖拽、双击自定义收录
			panels/
				MenuBar.tsx	# 顶栏：文件 / 编辑 / 视图 / 帮助菜单、工具条、项目名、视图开关与导入入口；窄窗工具条折到第二行
				ToolOptionsBar.tsx	# 第二栏工具选项：最左装饰标与当前工具图标，图形带线型 / 边框 / 填充与预览，线只显示种类图标，橡皮带模式，吸管带范围，画笔带模式分段，文本带字体样式
				Toolbar.tsx	# 八种工具，左键切工具；图形 / 线右键打开种类菜单，其余工具只挡系统菜单
				CanvasTabs.tsx	# 画布标签栏、双击标题就地改名、右键菜单、画布设置（主题 / 默认前景）与删除
				LayerList.tsx	# 图层树、组展开收起、显隐锁定、重命名、多选、右键菜单与跨组拖拽排序
				LayerContextMenu.tsx	# 图层行右键菜单：选择集判定、单层 / 组 / 多选命令、视口翻转、栅格化与键盘导航
				props/
					index.tsx	# 属性面板组合：多选汇总、单选头部与类型分发，艺术字走独立面板
					GeometryFields.tsx	# 位置尺寸输入：栅格 / 组只有位置，文本高度只读，艺术字盒宽可改，线的单格轴只读
					MultiSelection.tsx	# 多选：总范围、图层名与组合 / 合并 / 删除
					RasterProps.tsx	# 栅格：单元格数、范围与聚合样式
					TextProps.tsx	# 终端字：字体样式入口、内容、对齐、自动折行与图层样式
					ArtTextProps.tsx	# 艺术字：内容、字体、缩放 / 字距 / 行距、折行、填充、阴影色与对齐
					ShapeProps.tsx	# 图形：边框 / 填充开关、预览与样式浮层
					LineProps.tsx	# 线：字符与属性样式
					GroupProps.tsx	# 组合：成员数、范围与解组
				RegionStylePanel.tsx	# 选区样式：与画笔同款面板，批量写主选栅格
				StylePanel.tsx	# 常驻「样式」编辑器：固定编辑自定义笔 / 新文本，填充 / 阴影模式下提示设在第二栏
				options/
					EraserOptions.tsx	# 橡皮模式：置空 / 删数据两段开关，按住 Alt 时同步显示另一侧
					PencilOptions.tsx	# 画笔模式分段：自定义 / 填充 / 阴影，自定义与阴影带粗细滑杆
					BrushSizeField.tsx	# 第二栏整格方笔粗细滑杆，自定义与阴影共用
					PenOptionsGroup.tsx	# 第二栏画笔选项组：摘要按钮、色块与浮层接线，填充与阴影共用
					FillPenOptions.tsx	# 填充笔第二栏：经共用选项组接笔头摘要与填充色块
					ShadeOptions.tsx	# 阴影笔第二栏：经共用选项组接字形摘要与阴影色，另带粗细滑杆
					PickerOptions.tsx	# 吸管范围：颜色 / 字符 / 风格属性芯片，颜色与风格属性组标题整组开关，风格属性统管 11 个属性；组关闭时子芯片灰框斜线禁用，只能由组标题恢复；填充 / 阴影模式只取颜色
					TextOptions.tsx	# 文本第二栏：只写新建预设——字体样式、艺术字的缩放 / 字距 / 行距 / 颜色、排版与自动折行
				ComponentPanel.tsx	# 组件库：从选中存组、插入与删除，条目显示尺寸与成员数
				StatusBar.tsx	# 工具、坐标、选择、画布尺寸、缩放与存档错误信息
			overlays/
				ExportDialog.tsx	# PNG 导出范围、倍率、透明与扫描线
				HelpDialogs.tsx	# 快捷键一览（分组由表生成）与关于对话框，Esc 关闭
				ShapeStylePanel.tsx	# 单栏图形样式浮层：按预览打开，只编辑边框或只编辑填充，服务新建图形或当前图层
				ArtFacePanel.tsx	# 字体样式浮层：终端字 + 四个艺术字预设，样张由真实艺术字排版绘制
				ToolKindMenu.tsx	# 图形 / 线的工具种类菜单：当前项打勾与键盘循环
				PenTilePanel.tsx	# 笔头 / 字形磁贴浮层：网格、选中态与开合，填充与阴影共用
				FillPenPanel.tsx	# 填充笔头浮层：八种笔头；填充色在第二栏色块上直接取
				ShadePenPanel.tsx	# 阴影字形浮层：四种整格阴影字；颜色与粗细在第二栏
			styles/
				index.css	# 类名归属表与引入顺序，tokens 置首
				tokens.css	# 变量、元素重置、滚动条与拖拽光标
				shell.css	# 整窗外壳、应用骨架、左右栏、侧栏分隔与状态栏
				ui.css	# 原语：图标按钮、菜单项、停靠页签、浮层壳、预设磁贴、单元格预览、笔头 / 阴影字小样
				controls.css	# 段容器、表单、三态与颜色控件、快捷键提示、预览按钮
				menubar.css	# 顶栏栅格、菜单、工具条、项目名与右侧操作
				options.css	# 第二栏工具选项、画笔色块与笔头 / 字形磁贴、图形样式浮层与种类菜单
				canvas-tabs.css	# 画布页签与画布右键菜单
				stage.css	# 舞台、标尺、画布与编辑框
				layers.css	# 图层列表与图层右键菜单
				props.css	# 右栏图层元信息、文本属性与坐标
				style.css	# 样式字段、属性卡片、形状样张与线的只读元信息
				color-picker.css	# 取色浮层
				component-panel.css	# 组件库
				dialogs.css	# 对话框壳、确认框、导出与快捷键一览
				ai.css	# AI 设计栏与左缘手柄
	src-tauri/
		tauri.conf.json	# 窗口、构建钩子、打包目标与 CSP
		capabilities/default.json	# 主窗口权限：系统文件对话框 + 剪贴板写文本
		src/main.rs	# 外壳入口、单实例、托盘与 7 条命令：存档列出 / 读 / 写 / 删、导出写盘、打开时读文本、退出
		app-icon.png	# 图标源图，`npx tauri icon src-tauri/app-icon.png` 重新生成 icons/
	tests/
		model.test.ts	# 纯逻辑用例：空格判定、字符置空、字素簇、样式合并、手柄缩放 / 单轴手柄、悬挂移动手柄、选中框外扩命中与直线 Shift 吸附
		pointer.test.ts	# 指针状态机：宽字符命中、进入组内容命中、锁定成员穿透、可交互包围盒外扩、悬挂手柄起拖与取消回退
		text.test.ts	# 文本排版按完整字素簇推进
		buffer.test.ts	# 宽字符续格只占一列，连续宽字不连带吞噬
		persistence.test.ts	# 导入 / 存档逐格校正、线点与种类收口、坏图层丢弃与画布默认值
		layers.test.ts	# 锁定层级与组合、隐藏合并 / 栅格化、预设样式引用、空历史、艺术字盒宽 / 折行 / 互转与线图层创建 / 缩放
		components.test.ts	# 打包组件时隐藏 / 锁定图层的拒绝规则与整份样式引用校验
		paint.test.ts	# 画笔落笔：自定义逐属性写入 / 填充整格替换 / 阴影整格替换、方向与首笔、象限并集、置空、吸管与块字形合并
		fillPen.test.ts	# 填充笔纯模型：八档字形、级别边界、方向、反向补字形、方笔、象限与偏好吸附
		shade.test.ts	# 阴影笔纯模型：四种字形、非法值吸附与密度标签
		brush.test.ts	# 自定义画笔粗细吸附、方笔落格、画布裁切与偶数档锚点
		view.test.ts	# 侧栏宽度、字体样式 / 画笔 / 填充笔 / 阴影笔 / 图形与线条种类偏好读回与 setter 吸附
		artText.test.ts	# 5×7 点阵、艺术字排版 / 阴影 / 填充 / 对齐与参数校正
		shape.test.ts	# 图形掩码：矩形回归（含 2 行 / 2 列）、圆环闭合、三角收分、填充与宽字符、Shift 吸附
		line.test.ts	# 线条内核：取格并集、二次贝塞尔连通、包围盒与缩放、字符 / 宽字符落格、合成与包围盒
		color.test.ts	# 取色数学与槽换算：HEX 归一、HSV 往返、槽值分区与键
		clipboard.test.ts	# 剪贴板让位判据与载荷编解码：文字选区优先、输入 / 浮层让位、版本与越界拒绝
		api.test.ts	# Design API：读取、画布、绘制、单元格往返、图层操作、组件、选择、越界 / 锁定与一步撤销
		api.code.test.ts	# Code API：命名空间完整、脚本设计、一步撤销、错误保留编辑与画布切换
		api.image.test.ts	# 图片预览：PNG 交给宿主写入、文件名递增与不含 base64
		ai.test.ts	# AI 链路：一句话设计、事务一步回退、view_image 后下一次请求带图
		files.test.ts	# AI 虚拟文件存档：按会话 id 隔离、坏条目清洗、超限丢弃与写失败不抛错
		chat-storage.test.ts	# AI 聊天存档适配：索引 / 会话往返、缺失索引重建、非法 id、坏 JSON 与写失败
		reference.test.ts	# AI 引用文本：身份、组内路径、最外层归一、截断与画布摘要
		fakeCanvas.ts	# 测试用 canvas 2D 空实现
		designHost.ts	# 测试内存宿主：文档快照、撤销栈与活动画布记录
```

---

请用`tab`
