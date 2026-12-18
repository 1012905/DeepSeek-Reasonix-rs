# 文件索引

agent-tui 是终端 AI 代理客户端：adapter 后端以受监管子进程接入，经线协议与内部 shell 交换事件；crate 自 tui-terminal 向上单向分层

```text
agent-tui/
	AGENTS.md	# **必看规则**
	README.md
	startup.toml	# 出厂启动配置：/kernel 启动组，发版包放在可执行文件同目录
	adapters/	# 官方维护的适配器，语言不限，独立于 Rust workspace
		acp2rsjp/	# ACP 到适配器协议的桥；索引见 adapters/acp2rsjp/docs/INDEX.md
		opencode-adapter/	# OpenCode 适配器；索引见 adapters/opencode-adapter/docs/INDEX.md
		reasonix-adapter/	# Reasonix Studio（Rust host + Tauri）适配器，与 GUI 共用数据目录；架构见 adapters/reasonix-adapter/docs/architecture.md
	assets/
		assets.toml	# 资产清单：按目录声明 recipe、尺寸档、变体与输出
		icons/	# 单色 SVG 图标源
		portraits/	# 彩色头像源；预编码按格宽分档
		generated/	# 尺寸阶梯 RGBA 与 Sixel 预编码数据
		logo/	# 产品头像源（PNG，透明底，最近邻放大）；include_bytes 内嵌，不进 xtask 管线
	crates/
		adapter/	# tui-adapter：适配器子进程监管与 shell 对接
			src/
				flow.rs	# FlowGauge：每会话在途计数与 pause/resume 水位
				lib.rs	# AdapterSpec/Options/StartError 与启动入口
				runtime.rs	# 进程、握手、传输、请求关联、监督
			tests/
				process.rs	# 真实进程启动失败路径
		adapter-sdk/	# tui-adapter-sdk：适配器作者最小 SDK
			src/
				lib.rs	# Adapter trait；re-export model/protocol
		app/	# agent-tui：产品主二进制，组装各 crate
			src/
				app/	# 交互运行时：主循环、动作分派、命令与事件搬运
					actions.rs	# UiAction 分派、新会话首句、目标与分支落地
					bridge.rs	# 命令发送、事件回灌、宿主调用执行、阻塞交付与媒体事件落地
					guide.rs	# 引导循环：无适配器时渲染空引导屏，选启动组后重启
					logo.rs	# 落地页 Logo：产品默认配置、内联图片解析与墨迹居中
					ui_loop.rs	# 适配器生命周期与产品 UI 循环（贴边拖选端点、选区高亮）
				bin/
					input-lab.rs	# 键位/鼠标/选区/光标/粘贴验收 lab，--smoke 无头自检
					media-lab.rs	# 媒体契约验收：图片/数学/Mermaid/预算/性能基线
					render-gallery.rs	# 渲染画廊：widget 视觉验收页，含 smoke/bench 模式
					shell-repl.rs	# 无终端 shell 驱动：接真实 adapter 或合成事件；注入面可脚本化联调
				cli.rs	# 参数解析与帮助
				command/	# 非交互子命令
					demo.rs	# --demo 心跳与演示适配器身份
					smoke.rs	# --smoke 无头契约自检
				config/	# 用户配置面
					mod.rs	# TOML 配置、主题文件与键位覆盖
					inject.rs	# 注入清单：读 inject.toml、坏条目逐项回退、技能根落定
					settings.rs	# 配置映射、键位覆盖与写回节流
					startup.rs	# 启动配置：startup.toml 查找回退、启动组解析与重启参数
				host/	# 本机环境与宿主能力
					clock.rs	# 渲染时基、本地时区与时间上下文
					notifications.rs	# 通知策略、去重与发送
					rcip.rs	# 宿主能力：工具表（svg_viewer、agent 工具；echo 由 echo feature 打开）、brief 过滤、回灌与返回策略、执行
					stderr.rs	# TUI 期间把进程 stderr 收进临时日志，退出与 panic 时还原
					system.rs	# 本机信息采集：sysinfo 与终端探测一次，卡片只读
				io/	# 后台 worker 与外部进程
					blob.rs	# blob.get 分块、校验与按会话缓存的字节
					branch.rs	# 分支目录与切换 worker：列表、checkout、worktree，串行与超时
					clipboard.rs	# 剪贴板读图 worker：请求排队、结果回灌
					editor.rs	# 外部编辑器（Ctrl+G、/editor）
					git_snapshot.rs	# git 快照 worker：同根只留最新请求
					media.rs	# 媒体 worker 编排
					native_picker.rs	# 系统文件选择器：Windows PowerShell/WinForms、macOS osascript、Linux zenity/kdialog
					reveal.rs	# 文件树在资源管理器打开：Windows 用 explorer /select
					upload.rs	# 附件上行：blob.put 分块、单张重试与 prompt 收尾
				main.rs	# 入口与子命令分发
				orch/	# 多智能体编排宿主
					blocking.rs	# 阻塞窗口：结果未定时扣住发起会话的注入，派遣齐了一次交付；用户发消息打断时结果作废、扣住的注入放行
					catalog.rs	# 分支目录读取 worker：catalog 按需读 git，读不到的原因回宿主
					host.rs	# 编排宿主：SessionRead 端口、效果执行、命令关联、派遣结果回填、事件路由与通知收集
					notices.rs	# 编排通知：按收件人聚合、渲染注入正文与条数/字节封顶
					tools.rs	# RCIP 编排工具：调用体解析、请求构造与结果 JSON
					worktree.rs	# worktree 执行通道：后台 worker 与失败映射
			prompts/
				echo/	# echo 的两份文案（echo feature 默认关闭）
					summary.md	# 一行摘要，进 brief 的工具清单
					guide.md	# 用法说明，由 get_echo_guide_line 返回
				svg_viewer/	# svg_viewer 的两份文案
					summary.md	# 一行摘要，进 brief 的工具清单
					guide.md	# 画法说明，由 get_svg_viewer_guide_line 返回
				agent_*/	# 11 个编排工具的两份文案：summary.md 进清单，guide.md 由派生用法工具返回
			tests/
				adapter_pty.rs	# 适配器进程 PTY 验收：创建、压缩、宿主调用回路、SVG 出图与多智能体派遣回路
				fixtures/
					config.toml	# PTY 固定中文配置
				input_pty.rs	# 输入路径 PTY 回归
				orch_flow.rs	# 编排接线：派遣、继承、投递、回应、打断、补历史与 worktree
				orch_notices.rs	# 编排通知：路由、最后输出、请求选项、封顶与 User 不投递
				rcip_orch.rs	# RCIP 编排工具：默认值、错误码、写工具受理与宿主应答 JSON
		cache/	# tui-cache：缓存契约，作用域、按用途预算与带权重淘汰
			src/
				cached.rs	# Cached：quick_cache 封装、权重、作用域清理、就地改、统计与淘汰钩子
				lib.rs	# 公开出口与 crate 文档
				limits.rs	# 按用途的预算常量
				spill.rs	# 压缩溢出池：写淘汰、取回即删、按作用域清
				types.rs	# Scope、SessionKey 与 Class
		fs/	# tui-fs：目录读取、路径换算、git 快照与分支/worktree 操作；索引见 crates/fs/docs/INDEX.md
		input/	# tui-input：输入语义层，不触终端
			src/
				edit.rs	# 编辑词汇：移动、删除目标与编辑意图
				event.rs	# 归一化输入事件
				keymap.rs	# 通用键位表：chord、上下文栈与冲突
				lib.rs	# InputRouter 与路由
				mouse.rs	# 鼠标手势状态机
				paste.rs	# 粘贴清洗
				selection.rs	# 逻辑选区与复制，碰到不拆分区间扩到整枚
				word.rs	# 词边界
		media/	# tui-media：数学/Mermaid/SVG/图片媒体层
			src/
				lib.rs	# Artwork、占格与媒体请求、预算
				asset/	# 内置图片资产
					mod.rs	# AssetRef、分组查询、阶梯复用与档位适配
					generated.rs	# xtask 生成：分组、记录与预编码载荷
				image.rs	# 统一图片解析：来源、规格、变换与缓存
				math/	# LaTeX 双路径子模块
					mod.rs	# 数学文本/栅格双路径入口
					raster.rs	# RaTeX → RGBA
					text.rs	# LaTeX → Unicode
				mermaid/	# Mermaid 双路径子模块
					mod.rs	# Mermaid 双路径与回退
					raster.rs	# SVG → resvg RGBA
					text.rs	# Mermaid → 框线文本
				picture.rs	# 解码、缩放、半块转换与墨迹居中
				raster.rs	# 两条 SVG 路径共用：系统字体、em 锚定缩放与去预乘
				host_style.css	# 宿主样式表：注入根元素，供 guide 的类名使用
				svg.rs	# 宿主 SVG → RGBA：拒绝规则、样式注入、currentColor 与栅格
		mock-adapter/	# tui-mock-adapter：协议一致性 mock 适配器
			fixtures/	# blob 分块验证用 PNG
				gradient.png	# 渐变大图，image-large 脚本分块传输
				pixel.png	# 1px 小图，image 脚本取回验证
			src/
				main.rs	# 服务入口、故障注入与 CLI
				profile.rs	# full/core 能力矩阵
				server/	# stdio 服务器实现
					mod.rs	# 入口、分发、握手与通用工具
					writer.rs	# stdout 写线程
					state.rs	# 会话表、序号、回放与 pending
					session.rs	# 会话增删改查、attach 与 fork
					catalog.rs	# 模型/代理/思考等级/命令/补全
					manage.rs	# 供应商目录、保存、删除、探测与模型保存
					mcp.rs	# MCP 注入面：整份对齐、状态投影与会话级集合
					skills.rs	# 技能注入面：写入、删除、开关与挂载根
					prompt.rs	# prompt/interrupt/压缩
					goal.rs	# 目标的设置、暂停、恢复与清除
					blob.rs	# blob.get 分块
					flow.rs	# 流控与 UI 应答/放弃
					fixtures.rs	# mock 数据与图片 fixture
					turn/	# 回合脚本执行
						mod.rs	# 脚本选择、回合等待与排队推进
						script.rs	# 每个脚本的执行体（含 RCIP、SVG 与多智能体派遣）
						emit.rs	# 内容/事件/请求发射
			tests/
				conformance/	# stdio 一致性套件：握手与能力档、目录、会话、回合、内容、goal、管理面、注入面
				shell_e2e.rs	# 进程级 E2E：真实 mock adapter 驱动 Shell reducer
		model/	# tui-model：三方共享中立领域模型
			src/
				lib.rs	# 模块声明与 crate 根 re-export
				ids.rs	# 会话/回合/请求/命令标识与事件序号
				capability.rs	# 能力契约：域、feature、依赖、声明集与解析结果
				session.rs	# 会话元数据、模型与 agent 目录
				manage.rs	# 供应商与模型管理契约：字段支持、探针与保存形状
				mcp.rs	# 注入面契约：MCP 清单、连接状态、技能草稿与作用域
				provider.rs	# 模型名→供应商静态规则表与 resolve_provider
				content.rs	# 回合内容块与 blob 引用
				status.rs	# 待办、子代理、状态字段与压缩
				goal.rs	# 会话级目标：阶段、进度与附注
				error.rs	# 错误码与适配器错误
				ui.rs	# UI 请求、字段描述与应答校验
				command.rs	# 适配器命令、应答与目录条目
				event.rs	# 适配器事件、信封与回放条目
				tests.rs	# 序列化与校验单测
		orch/	# tui-orch：多智能体协作宿主接口
			src/
				contract.rs	# 请求/应答/效果/事件、分支目录形状、失败码与标识
				core.rs	# OrchCore：handle/observe/on_effect_result、访问与写动作
				policy.rs	# 可见/可操作范围、审批开关与资源白名单
				read.rs	# SessionRead 端口、会话事实与状态
				spawn.rs	# 派遣状态机：worktree、载入、建会话/分叉、覆盖、首句
				topology.rs	# 父子拓扑，只在宿主内存
				view.rs	# 上下文树、条目种类与截断
				watches.rs	# 监听注册表：异步次数与阻塞一次性
			tests/
				orch/	# 范围与可见性、发送/回应/打断、派遣、监听、观察
		protocol/	# tui-protocol：NDJSON JSON-RPC 线协议
			src/
				events.rs	# 事件信封/回放条目的 re-export
				lib.rs	# 版本、错误、NDJSON、base64、schema
				message.rs	# JSON-RPC 信封与严格校验
				methods.rs	# 方法名与 typed params/result
		rcip/	# tui-rcip：带内能力调用协议
			prompts/
				brief.md	# /rikkatui 注入的协议说明，工具清单与返回策略运行时填
			src/
				lib.rs	# 信封常量与出口
				message.rs	# brief、时间上下文、多智能体事件与结果消息生成
				parse.rs	# 增量解析：正文段、调用与拒绝
				result.rs	# 结果信封读取：拆回每条调用的 id、状态与正文
				tool.rs	# ToolSpec、回灌策略与注册表
		core/	# tui-core：画布、样式、文本测量、帧与命中区
			src/
				border.rs	# 边框字符集
				canvas.rs	# 单元格画布、宽字符与渐变着色
				frame.rs	# Frame/Painter：一帧收集什么
				geometry.rs	# Rect/Size/Padding
				hit.rs	# 光标请求、命中区、提示载荷与 z 序
				image.rs	# 图片载荷、放置、墨迹空白与编码预算
				lib.rs
				snapshot.rs	# 黄金帧快照
				style.rs	# Color/Style/Gradient/Cell
				text.rs	# span、换行、不拆分区间、测量缓存、字节边界
				textmap.rs	# 可选区几何与取点
		token/	# tui-token：纯启发式文本 token 估算；索引见 crates/token/docs/INDEX.md
		render/	# tui-render：渲染树、布局与 widget
			src/
				layout.rs	# 测量与约束求解
				lib.rs	# 重导出 core 的绘制词汇
				renderer.rs	# Renderer：树 → 帧
				tree.rs	# 渲染树、约束、滚动、虚拟状态
				widget/	# 节点绘制实现
					block.rs	# 块、边框、标题
					image.rs	# 图片占位
					list.rs
					mod.rs	# widget 分发
					scroll.rs
					stack.rs
					table.rs
					virtual_list.rs
			tests/
				frames.rs	# 黄金帧、布局、虚拟化
		shell/	# tui-shell：纯逻辑前端与 reducer
			src/
				action/	# 前端自有动作、动作名解析与默认键位表
					mod.rs	# 子模块与公开导出
					kind.rs	# Action 动作枚举
					parse.rs	# 配置动作名解析
					keymap.rs	# default_keymap 默认键位表
					tests/	# 键位解析与配置解析单元测试
				attention.rs	# 注意力队列
				capabilities.rs	# 动作表与动作级能力前置
				lib.rs
				projection/	# 会话转录投影
					mod.rs	# 公开类型、容量上限与投影状态
					item.rs	# 条目、回合、宿主调用等数据类型
					event.rs	# 事件入口、分发、用户提示分类与压缩
					content.rs	# 正文、思考、工具调用/结果、diff、图片与文件正文
					host.rs	# RCIP 流解析与宿主调用生命周期
					turn.rs	# 回合收尾、运行判定与回灌等待标记
					tree.rs	# 子代理归属与子条目树
					usage.rs	# 系统提示词、上下文估算与用量累计
					budget.rs	# 条目预算、裁剪、回退与字节核算
					tests/	# 单元测试：events、thinking、host、budget
				shell/	# reducer 子模块
					commands/	# 出站命令与动作分发
						mod.rs	# 子模块声明
						session.rs	# 会话新建、列举、分叉、回退、改名与删除
						attach.rs	# 附着、只读查看、补历史、加载看护与保留淘汰
						models.rs	# 模型/智能体/供应商目录预取、切换与管理面
						inject.rs	# MCP 清单、技能增删与挂载根
						prompt.rs	# 提示词投递、宿主结果回灌、编排事件与技能触发
						control.rs	# 权限档位、打断、压缩与目标操作
						request.rs	# 请求应答、放弃与命令调用
						discovery.rs	# 命令/技能目录、文件补全与附件字节
					events/	# 事件摄取
						mod.rs	# 子模块声明与回合终结判定
						ingest.rs	# 实时/回放入口、序号推进、缺口修复与宿主调用收集
						payload.rs	# 载荷落地：元数据、请求、回合终态、待办/子代理/状态字段、目标提醒
						session.rs	# 会话条目：丢弃、标题、建项、元数据与提示注入
						attach.rs	# 附着页发起、缓冲接管与收尾摊平
						capabilities.rs	# 能力集替换：目录清空、加载复位与保留重算
						notify.rs	# 目标活跃判定与完成提醒
					mod.rs	# Shell 类型、命令关联与保留命令
					replies.rs	# 应答入口、attach 页归属与分页收尾
				state.rs	# AppState：累计声明与有效集、会话表、目录级技能目录、排队镜像与回合终态
			tests/
				shell/	# reducer 行为：命令/补全、blob、目录、压缩、事件、目标控制与提醒抑制、注入、请求应答、会话、排队
				main.rs
				rcip.rs	# 正文包裹落成宿主调用条目，回合收尾交付、回填与信封补全文
				requests.rs	# 审批与表单应答
				sessions.rs	# 会话、attach、回放与分叉
				support/	# 共享夹具
					mod.rs	# 适配器、能力集与会话种子
		terminal/	# tui-terminal：终端后端
			src/
				bin/
					terminal-lab.rs	# 终端交互验收，--script 供 PTY 回归，--probe-images 探测图片能力
				caps.rs	# 终端选项与能力快照
				clipboard/
					dib.rs	# CF_DIB/CF_DIBV5 转 PNG，尺寸与像素闸门
					image.rs	# 平台读图：注册 PNG、CF_DIB、osascript、wl-paste/xclip
					mod.rs	# 写入调度与读图出口
					png.rs	# 注册 PNG 的截断、尺寸与解压校验
					text.rs	# OSC 52 + arboard
				identify.rs	# 终端身份：which-terminal 探测名与版本
				image.rs	# Sixel 发射：异步编码、降采样降级、裁剪、文字覆盖重画
				input/	# 跨平台输入泵与解析
					mod.rs	# 输入泵
					unix.rs	# crossterm 事件泵
					vt.rs	# VT 解析器
					windows.rs	# win32 读取与解析
				lib.rs	# 公开出口与事件转换
				notify.rs	# OSC 777/99/9 与 BEL 通知
				osc.rs	# OSC 构造与清洗
				seq.rs	# 模式序列与恢复
				session.rs	# 生命周期、恢复与格像素上报
				win32.rs	# console 模式封装
			tests/
				pty_lifecycle.rs	# PTY 生命周期回归
		rikka-tui/	# rikka-tui：组件层，只依赖 core/render/input
			locales/
				en-US.json
				tips.en-US.json
				tips.zh-CN.json
				zh-CN.json
			src/
				lib.rs
				theme.rs	# 三十一条语义色、内置六花紫/浅色/深色主题与 JSON 覆盖
				text.rs	# 显示宽度与截断
				row.rs	# 正文行：底色（含左边界）、缩进、间距与行级命中
				node.rs	# 拼装叶子：底色块、命中块、样式补丁与定位文本
				button.rs	# 按钮：可点文本、悬停底色与提示行
				field.rs	# 输入位：前缀、模式标签、占位符、窗口、单行密文掩码、原子着色与两态卡内滚动
				editor/	# 编辑器：约束、原子、选区、撤销与历史
					mod.rs	# Editor、EditorSpec 与访问器
					atom.rs	# 内联原子：区间旁注、整枚编辑语义与发送展开
					edit.rs	# 插入、删除、kill/yank 与命令入口
					history.rs	# 撤销栈、合并窗口与历史召回
					motion.rs	# 光标移动与选区
					text.rs	# 规范化、字形与词/行边界
					vim.rs	# Vim 输入：模式、计数、操作符、动作、文本对象与寄存器（feature vim，默认开）
					tests.rs
				select.rs	# 可选列表行：标记、截断与整行底色
				entry.rs	# 两行条目（标记、主标题、尾注与副标题）与单行勾选选项（引子、说明列、尾注、图标）
				spinner.rs	# 运行指示：帧表、周期与相位取字形
				list.rs	# 列表游标、可见窗口、环形定位与首字母匹配
				search.rs	# 搜索框：编辑器、显示映射、聚焦态与浅底图标外观
				notification.rs	# 通知系统：右上角 toast 的队列、时长与堆叠
				surface/	# 窗口原语：定位算术与外框
					mod.rs	# 出口
					geometry.rs	# 尺寸策略与锚点
					shell.rs	# 圆角面板、上边框标题带、底栏、遮罩与只画边的边框层
				markdown.rs	# 流式 Markdown；围栏语言留给卡片分词
				highlight/	# 代码分词：语言识别、行级词法与 token 类
				i18n.rs	# 翻译函数与语言切换；资源文件随本 crate
				tips.rs	# 落地页提示语：编译期嵌入的随机条目
				tooltip.rs	# 提示浮层：触发绑定、内容工厂与贴组件摆放
				tree.rs	# 树行引导线：`├`/`└`/`│` 与按层列宽
		ui/	# tui-ui：UI 层
			src/
				api.rs	# app → UI 的通知接口
				attachment.rs	# 草稿附件：编号、字节表与张数/体积限额
				cards/	# 正文卡片的行构造：只产出 Row，不写绘制
					mod.rs	# 行构造原语：推文本行与媒体行、消息组落款
					reuse.rs	# 复用判据与装配（build_rows）
					items.rs	# 条目分发
					thinking.rs	# 思考块：耗时标题、流式预览与两态卡片
					card.rs	# 卡片：共底色的行组、卡后间距与左边界
					clip.rs	# 卡片正文截取：行数与字节上限
					header.rs	# 名片：左图右文，无图时只排信息
					diff.rs	# diff 统一视图与并排分流
					diff_split.rs	# 并排两栏、行配对与栏内预换行
					tool.rs	# 工具卡：● 标题（关键字段摘要）与结果，折叠/展开两态
					host.rs	# 宿主调用卡：状态点、关键字段或载荷预览、结果摘要与展开全文
					blocks.rs	# 文本与媒体块
					file_card.rs	# 写文件卡：路径、增删行与内容正文
				command.rs	# 保留命令、`/goal` 与 `/skill` 的落地页形态与跨屏导航
				goal_command.rs	# `/goal` 语法解析：控制词、预算写法与非法形态
				diff.rs	# unified patch 解析、行号宽度、行文本与行色
				dispatch.rs	# 逐条分派：Outcome、FocusPath 与 apply_ops
				file_content.rs	# 文件内容摘要（卡片与轨迹共用）
				focus.rs	# 焦点归属：TextFocus、输入位写入与 route_info（含浮层键位上下文）
				format.rs	# 零散格式化：截断预览、时长、关键字段、目标摘要与错误码（卡片与轨迹共用）
				i18n.rs	# 会话状态与前端错误的文案映射；语言本体在 rikka-tui
				input/	# 通用编辑入口
					mod.rs	# 子模块入口
					edit.rs	# 编辑效果统一入口（所有宿主共用）
					host.rs	# 输入位宿主：卡内滚动、贴边拖选与视觉行移动（对话与落地页共用）
				layout.rs	# 共用版面：页边距、滚动轨与 content_rect
				lib.rs	# 公开出口与 Ui
				logo.rs	# 落地页品牌对象：三态、回退链、墨迹内缩与阶段选择
				media/	# UI 媒体队列与成品缓存
					mod.rs	# MediaStore：Cached 成品条目 + 在途表 + 常驻表，按会话清理
					pinned.rs	# Global 常驻表：内置头像按（资产, 格像素）只解一次
					codec.rs	# 成品条目的溢出格式：只收像素成品，压缩后交给 Spill
					text.rs	# 错误文案与媒体模式
					request.rs	# 媒体键与请求构造
					paint.rs	# 成品转文本节点与图片等待期占位框
					tests.rs
				placeholder.rs	# 无媒体构建的虚线占位框
				popups/	# 浮层：Overlay 协议、键位上下文、OverlayId 与一个栈
					mod.rs	# Overlay trait（含键位上下文）、OverlayId、Stack、焦点、点外面收起与叠层次序
					branch.rs	# 分支管理：本地/远程列表、目标段（当前目录/worktree/新建）与两段焦点
					completion.rs	# 补全：候选前提、替换与两个屏共用的浮层（落地页走屏幕级栈）
					history.rs	# 历史
					kernel.rs	# 启动组选择器：`/kernel` 列表、确认前选中
					list_body.rs	# 列表浮层共用的行与导航
					rewind.rs	# 回退列表：回合预览、预选与提交
					draft.rs	# 全屏草稿
					image.rs	# 图片预览：缩放、手势拖动与指针锚定
					lifecycle.rs	# 适配器生命周期：挂起等待与退出确认
					picker.rs	# 模型/代理/思考等级选择器
						file_picker/	# 文件选择器：三栏文件管理器、列头排序、路径编辑与斜杠搜索
						mod.rs	# 选择器状态、Overlay 协议与打开入口
						dir.rs	# 目录读取、过滤与排序
						nav.rs	# 定位、向上、路径解析与快捷入口
						input.rs	# 键位、字母跳转、搜索分派、命中与系统选择器回传
						compose.rs	# 面板排版与行视图装配
						list.rs	# 主列表：列宽、表头排序与逐行拼装
						chrome.rs	# 侧栏（含底部系统选择器按钮）与面包屑：分节、高亮与逐段命中
						format.rs	# 时间与大小格式化
						tests.rs
					confirm.rs	# 确认框
					goal.rs	# 目标详情弹窗：阶段、进度、目标与附注
					shortcuts.rs	# 快捷键速查：F1 面板、单/双栏版面、滚动与叠放次序
					skills.rs	# 技能列举：裸 `/skill` 的只读列表，选中把 `/skill:<名字>` 填回草稿；对话屏按会话、落地页按目录级目录
				route.rs	# 当前屏与键位上下文
				routes.rs	# 路由表：语义请求到落点、轨迹绑定与宽度门
				screens/	# 一屏一目录：拼装、绘制、键位、命中与本屏常量
					mod.rs	# 子模块入口
					chat/	# 对话屏
						mod.rs	# 输入卡、状态行（含目标芯片）、提示行（运行指示）、待办条与 ChatView/RowsKey
						view.rs	# 对话屏版面：落地、正文、输入卡与状态行
						layout.rs	# 输入簇高度阶梯：谁先让位
						request/	# 请求面板：底部问答面板
							mod.rs	# 面板状态、页切片与逐 ChatView 对账
							page.rs	# UiRequest 摊平成平铺页
							compose.rs	# 头部、标签页、题面、选项窗（末项是自定义行）与底栏
							input.rs	# 键位、命中、页切换与光标
							answer.rs	# 取值、校验与 Respond/Dismiss
						input/	# 对话屏输入
							attach.rs	# 图片粘贴：双触发去重、chip 插入与附件收集
							mod.rs	# 子模块入口
							chat.rs	# 对话视图的消息分派与补帧判定
							hit.rs	# 命中区：点击落在哪一行、哪个按钮上
							keys.rs	# 动作、按键、发送与代理切换
							scroll.rs	# 滚动、光标与正文/输入位的贴边拖选
						transcript/	# 正文虚拟滚动
							mod.rs	# 产物与复用判据
							row.rs	# 正文行组合：文本行走 rikka-tui，媒体行在这里
					files/	# 文件树屏：展开集合、目录快照、git 标记与拖拽源
						mod.rs	# 类型定义、常量与 View 实现
						view.rs	# 版面：头部（根名:分支，改动数贴右沿）、贴顶父目录、缩进行、标记与逐行命中
						tree.rs	# 读目录、重建平铺行、祖先链与只看改动投影
						git.rs	# 标记聚合、请求编号与过期结果丢弃
						nav.rs	# 展开/折叠、激活、字母跳转与移动
						input.rs	# 效果分派、屏级 Ctrl 键位与命中前缀
						actions.rs	# 打开入口（来源列 30% 开列）、开关列、git 请求、提及与拖拽
						tests.rs
					guide/	# 引导屏
						mod.rs	# 空屏：无输入位，只挂屏幕级启动组选择器
					launchpad/	# 落地页
						mod.rs	# 版面解算、输入卡（随草稿长高）、焦点交接、命令补全（压屏幕级浮层；`/goal` 设定建会话）、分支待选/确认与 View 实现
						view.rs	# 版面：品牌区、输入卡、最近会话与底角（目录/分支两个按钮与 `*`）
					pages/	# 设置/帮助/诊断
						mod.rs	# 页面类型、行分派与 View 实现
						view.rs	# 只读页版面
						settings.rs	# 设置项、行清单与改值；有管理能力时挂供应商/模型入口
						help.rs	# 键位表
						doctor.rs	# 适配器与按域展开的能力树
						input.rs	# 滚动、返回与全局导航
						body.rs	# 只读页正文：标题、行清单、可点行与底栏
					providers/	# 供应商管理屏：`/provide` 命令入口，宽屏左列表右表单，窄屏两级
						mod.rs	# 视图状态、供应商/模型草稿、卡片行与浮层行
						view.rs	# 版面：纯标题页眉、左右分栏、底栏与浮层叠放
						list.rs	# 两行条目、标题三态、选中整块与顶部新建入口
						card.rs	# 表单：抬头标签、连接分区、模型表与动作栏
						panels.rs	# 拉取模型、编辑模型与确认浮层
						input.rs	# 键盘、字段编辑、方向键按轴切换左右栏、保存/删除确认与命中
					sessions/	# 会话管理屏：工作区栏、会话列表与搜索
						mod.rs	# 视图状态、输入位视图参数与 View 实现
						view.rs	# 版面：标题行搜索框、工作区栏、会话列表与重命名行
						items.rs	# 条目构造、过滤、分组与可见集
						workspaces.rs	# cwd → 主 checkout 缓存、分组键与重名工作区前缀
						body.rs	# 标题行、两行一条的工作区栏、单行会话列表与底栏的层
						input.rs	# 效果分派、命中区与编辑落点
						keys.rs	# 键位、单键动作与列表/工作区移动
						focus.rs	# 焦点轮转与搜索栏进出
					trajectory/	# 轨迹屏：行表、选中、展开与泳道
						mod.rs	# 视图状态、行重建、键盘与点击
						view.rs	# 版面：抬头、正文行、展开体与底栏（底色/文本/命中分层，底栏走 button）
						lanes.rs	# 输入/模型/工具三段的时间切分与格映射
						lines.rs	# 折叠行、行首状态标记、类型徽章、展开体分段文本与子代理子条目行
				system.rs	# 本机信息快照：app 下发，卡片只读
				state.rs	# 表现状态：UiState 按用途分组
				shortcuts.rs	# 快捷键速查：五个分组、浮层键位上下文与编辑命令归类
				sync.rs	# 窗口与前端状态对账：请求开合、补全重算、落地页技能目录补拉、会话消失时的缓存清理
				tests.rs	# 命令映射与代理轮换
				theme.rs	# 状态色调、模型名与思考等级配色；主题本体在 rikka-tui
				tooltip.rs	# 绑定提示层：悬停计时、点击钉住、点外吞掉与层合成
				view/	# 视图契约
					mod.rs	# View trait、Cx、Surface 与整帧合成
					state.rs	# ViewStates：按 Screen 建/取/清理视图
				window/	# 窗口管理器：列、浮层与结构变更
					mod.rs	# WindowManager：列容器、焦点、返回栈、开列关列与开列宽度换算
					columns.rs	# 列的整帧合成、分隔线与折叠标记
					inset.rs	# 列内子屏：身份、槽位落位、焦点与随宿主存亡的结算
					layout.rs	# 宽度解算、百分比取整、折叠、版面缓存
					resize.rs	# 分隔线拖拽与键盘调宽
					overlay.rs	# 浮层栈转发
					apply.rs	# 关闭类 Op 的执行点
					op.rs	# 结构变更：Op、OpenWidth、CloseScope、Applied
					bind.rs	# 屏生命周期绑定：锚屏失活时关闭绑定屏
					tests.rs

			tests/
				frames/	# 黄金帧与交互：对话/启动页/会话/输入/浮层/技能/媒体/选择器/文件树/轨迹/思考/流式/压缩/rcip/目标
		work/	# tui-work：键控作业与线程组
			src/
				lib.rs	# Board、Submit、Stats
				pool.rs	# Pool：有界 worker、每线程状态、panic 兜底与关闭
		xtask/	# xtask：仓库检查与 schema 导出
			examples/
				protocol-repl.rs	# NDJSON REPL
			src/
				main.rs	# 边界与依赖检查、schema 导出、开发启动
				assets.rs	# 清单驱动的资产生成：ladder/tiers、着色、Sixel 与 --check
			tests/
				file_length.rs	# 源码行数预算，超限仅告警
	docs/
		AGENTS.md
		Agent-Teams.md	# 智能体团队：宿主接口、RCIP 工具、事件唤醒、策略与边界
		architecture.md
		INDEX.md
		json-rpc-api/	# 前端与适配器线协议分模块文档；入口 README.md
			README.md	# 入口：写法约定、模块地图、阅读路线、速查索引、校验与演进
			transport.md	# 传输与帧：进程、NDJSON、信封、坏帧、文本安全
			lifecycle.md	# 握手与生命周期：initialize/shutdown、版本、Limits、超时、全局事件
			capabilities.md	# 能力目录与门控：能力表、前置、方法门、硬门事件
			events.md	# 事件通道：信封、notice、序号、回放、stream_rebuilt、流控
			errors.md	# 错误：错误码、AdapterError、error 事件、归属
			sessions.md	# 会话：SessionMeta、状态机、session.* 方法与会话事件
			chat.md	# 回合与内容：prompt、compact、PromptDelivery、内容块、上下文注入
			interaction.md	# 交互：UiRequest、应答值、生命周期、权限、挂起与退出确认
			catalog.md	# 目录与管理面：模型、供应商、代理、命令
			injection.md	# 注入面约定：MCP 与技能共用的幂等、所有权、持久性
			skills.md	# 技能：SkillSpec/SkillDraft、skills.* 方法
			mcp.md	# MCP：McpServerSpec/McpState、mcp.list/apply、会话级注入
			goal.md	# 目标：GoalState、goal.* 方法、goal 事件
			status.md	# 状态与用量：Usage、todos、subagents、status_fields、status_usage
			files.md	# 文件与 Blob：files.complete、BlobRef、blob.get/put
		RCIP.md	# 带内能力调用：线格式、解析、工具表与扩展
		requirements.md
		terminal-e2e.md	# Windows 协议级 E2E
		ui/
			components/	# 终端 UI 组件分模块文档；入口 README.md
				README.md	# 入口：分层边界、写法约定、模块地图、文件速查、验收与新增组件落点
				render.md	# 绘制原语：12 种 Node、值类型、Frame/Painter、与组件层的衔接
				primitives.md	# 基础构件：node/button/text/tree/layout/list/select/entry/section/chip/spinner/theme/tooltip
				markdown.md	# 流式 Markdown 与代码高亮
				editor.md	# 编辑器与 Vim 输入层
				field.md	# 输入位与焦点：FieldSpec/FieldWindow/FieldScroll、SearchField、FieldHost、TextFocus
				input.md	# 输入分派、选区与对外接口
				media.md	# 媒体系统与通知
				screens.md	# 十个屏：引导、落地页、对话、会话管理、文件树、轨迹、供应商管理、设置/帮助/诊断
				transcript.md	# 正文行模型：行类别、竖线与聚焦、提示行、卡片底色、展开收起锚定
				transcript-cards.md	# 正文卡片：工具卡、思考块、子代理树、宿主卡、文件正文与 diff
				overlays.md	# 浮层机制与窗口外壳：策略、outside、Stack、焦点、外壳、锚点
				overlay-kinds.md	# 15 种窗口：补全、历史、技能、分支、回退、全屏草稿、图片、确认、目标、挂起、退出、选择器、文件选择器、启动组选择器、速查
				request-panel.md	# 请求面板与表单校验、裸 Ctrl+C
			design-spec.md	# 设计规范：按钮字形留白、悬停底色与主操作悬停一档
			interaction-guidelines.md
			window-model.md	# 窗口模型：列、子屏、浮层、屏与消息链
	schema/
		message.schema.json	# JSON-RPC 消息 schema
		protocol.schema.json	# 方法/事件/模型目录 schema
	scripts/
		terminal-e2e.ps1	# pywezterm 环境与运行入口
		terminal_e2e.py	# 协议级 E2E 用例
		release_pgo.py	# 两遍 PGO 发版构建：插桩、无头训练、合并 profile、重编
	tools/	# 独立工具集；子项目之间互不引用
		docgen/	# Rust 项目 Markdown API 文档生成器；索引见 tools/docgen/docs/INDEX.md；用法见 tools/docgen/README.md；仅在用户明确提及时查看
		llm-gateway/	# 本地跨域代理网关；用法见 tools/llm-gateway/README.md；仅在用户明确提及时查看
		rikka-agentjs/	# Web AI Agent SDK；索引见 tools/rikka-agentjs/docs/INDEX.md；仅供 termgrid 使用
		termgrid/	# 终端 UI 设计台；索引见 tools/termgrid/docs/INDEX.md
```
