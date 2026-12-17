# 文件索引

```text
rikka-agentjs/
	.gitignore
	.prettierignore
	AGENTS.md
	eslint.config.js
	LICENSE
	package.json
	package-lock.json
	README.md
	tsconfig.base.json
	tsconfig.typecheck.json
	docs/
		INDEX.md
		requirements.md
	packages/
		llms/	# @rikka-agentjs/llms：OpenAI 兼容传输层
			package.json
			tsconfig.json
			vite.config.js
			vitest.config.js
			src/
				types.ts	# 配置、消息、请求响应、流事件、用量
				errors.ts	# LLMError 与错误分类
				utils.ts	# zod 投影、baseURL 归一、模型家族补丁
				client.ts	# 请求构造、非流式解析、静默守卫
				stream.ts	# SSE 解析与流式组装
				llm.ts	# LLM 门面、静默超时与重试
				index.ts
				client.test.ts
				stream.test.ts
				llm.test.ts
				utils.test.ts
				models.live.test.ts
				testing/
					mock.ts
					types.ts
		agent/	# @rikka-agentjs/agent：通用运行时
			package.json
			tsconfig.json
			vite.config.js
			vitest.config.js
			src/
				Agent.ts	# 状态机、turn 循环、事件、中止、模型与会话控制
				types.ts	# 配置、消息与内容 parts、工具、命名空间、视觉上下文、插件、snapshot、环境、事件、上下文与轨迹类型
				code-apis.ts	# code 命名空间注册表：标识符、保留字与重名校验、稳定排序与全名索引
				errors.ts	# AgentError、AgentBusyError、AgentDisposedError
				snapshot.ts	# 不可变 snapshot 构造
				utils.ts	# uid、错误归一、消息转换、用量累加
				compression.ts	# 轮次边界、按条与按角色 token 估算、摘要、归档与回退
				trace.ts	# 轨迹记录、视觉上下文摘要、原始文本截断、轮次淘汰
				files/
					types.ts	# 虚拟文件：配置、storage、mime 与结果类型
					store.ts	# 扁平文件表：文本与二进制、名称/限额校验、串行队列、懒加载与保存回滚
					store.test.ts
					tools.ts	# 8 个 file_* 与 view_image：读写、编辑、检索、语法检查与按需看图
					tools.test.ts
				index.ts
				env.d.ts	# ?raw 模块声明
				Agent.test.ts	# 循环、审批、中止、压缩、模型切换、snapshot
				Agent.session.test.ts	# setGeneration、setReasoning、updateLLM、rewind、regenerate、replaceMessages、流式合并
				Agent.context.test.ts	# snapshot.context、compress、setCompression
				Agent.trace.test.ts	# turn/step/tool 树、raw 截断、订阅与清空
				Agent.code.test.ts	# code 呈现与嵌套调用
				Agent.code.inline.test.ts	# agent + InlineCodeRuntime 端到端
				Agent.code.apis.test.ts	# code 命名空间：全名事件、SDK 声明、共享限额、构造期校验
				Agent.visual.test.ts	# 视觉上下文：临时消息、未开视觉跳过、多源合并、轨迹脱敏
				Agent.environment.test.ts	# 环境内省：工具分组、审批标记、插件、提示词与压缩刷新
				Agent.files.test.ts	# 虚拟文件：wire、toolInfo、run、view_image 注入、reset/rewind/压缩与持久化
				compression.test.ts	# 估算、边界、摘要、归档、force 与回退
				tools/
					registry.ts	# 注册、重名检测、schema 投影
					execute.ts	# 解析、校验、审批、执行、错误归一
					registry.test.ts
					execute.test.ts
				presentation/
					native.ts	# 全部工具 schema
					code.ts	# run_code、run 与 tools / 命名空间绑定树
					code.test.ts	# 绑定排除、run 参数与空输出
				prompt/
					compose.ts	# 系统提示词分层与来源分段
					sdk.ts	# code SDK 生成：工具、命名空间与声明块
					code-mode.md	# code 模式调用契约，构建时经 ?raw 内联
					virtual-files.md	# 虚拟文件说明，构建时经 ?raw 内联
					sdk.test.ts
					compression.ts	# 摘要提示词
				testing/
					mock.ts	# 假 LLM、响应与 SSE 构造
		code-runtime/	# @rikka-agentjs/code-runtime：代码执行缝
			package.json
			tsconfig.json
			vite.config.js
			vitest.config.js
			src/
				index.ts	# 公共导出
				types.ts	# CodeRuntime、请求/结果、限额、约束、命名空间绑定树与错误类型
				protocol.ts	# host/worker 消息联合类型与全名清单校验
				sandbox.ts	# AsyncFunction 执行、绑定名称校验与绑定树、输出收集、倒计时与错误归一
				inline.ts	# InlineCodeRuntime
				worker.ts	# createWorkerCodeRuntime 与 host 侧 RPC
				worker-entry.ts	# worker 侧入口，./worker 子路径
				sandbox.test.ts
				inline.test.ts
				worker.test.ts
				worker-entry.test.ts
		browser/	# @rikka-agentjs/browser：浏览器插件
			package.json
			tsconfig.json
			vite.config.js
			vitest.config.js
			src/
				index.ts	# 公共导出
				plugin.ts	# createBrowserPlugin：controller、工具、提示词、上下文与 mask 生命周期
				tools.ts	# DOM 工具：闭包持有 controller，只用索引交互
				types.ts	# BrowserPluginConfig
				prompt.md	# 浏览器操作规则
				plugin.test.ts	# 提示词、上下文、工具开关与 mask 生命周期
				tools.test.ts	# DOM 工具成功与失败路径
				testing/
					layout.ts	# happy-dom 元素几何桩
				controller/
					PageController.test.ts
					PageController.ts
					actions.ts
					env.d.ts
					dom/
						getPageInfo.ts
						index.ts
						dom_tree/
							index.d.ts
							index.js
							type.ts
					mask/
						SimulatorMask.module.css
						SimulatorMask.ts
						SimulatorMask.test.ts	# hide 动画窗口内重新 show
						checkDarkMode.ts
						cursor-border.svg
						cursor-fill.svg
						cursor.module.css
					patches/
						react.ts
					utils/
						index.ts
		react/	# @rikka-agentjs/react：hooks
			package.json
			tsconfig.json
			vite.config.js
			vitest.config.js
			src/
				useAgent.ts	# useSyncExternalStore 订阅 snapshot，动作函数引用稳定
				useAgentSelector.ts	# 细粒度选择，默认 Object.is，可传自定义比较
				index.ts
				testUtils.ts	# 假 Agent、快照与挂载（测试专用）
				useAgent.test.ts	# 订阅、委托、卸载、agent 切换、SSR、真实 Agent 联动
				useAgentSelector.test.ts	# 选择隔离、自定义比较、agent 切换、卸载、SSR
		chat-core/	# @rikka-agentjs/chat-core：headless 会话控制器与会话组
			package.json
			tsconfig.json
			vite.config.js
			vitest.config.js
			src/
				session.ts	# ChatSession：草稿、附件、发送/停止/重试/编辑重发（含图片回填）/清空/压缩/设置原地更新
				workspace.ts	# ChatWorkspaceStore：会话实例表、当前选中、标题、未读、排序、全局设置与全局环境、持久化编排
				persistence.ts	# 工作区索引、单会话记录、ChatStorage 与内存/localStorage/IndexedDB 适配器
				items.ts	# 消息投影：工具结果配对、流式草稿、摘要项
				settings.ts	# 设置草稿与 LLMConfig/capabilities/generation 的映射与校验
				types.ts	# 快照（含环境）、渲染项、设置与本地提示类型
				index.ts
				items.test.ts
				settings.test.ts
				session.test.ts
				workspace.test.ts
				persistence.test.ts	# 记录校验、内存往返、localStorage 损坏与删除
				workspace.persistence.test.ts	# hydrate、自动保存、重命名/关闭、设置与错误上报
		chat-react/	# @rikka-agentjs/chat-react：极简聊天 UI
			package.json
			tsconfig.json
			vite.config.js
			vitest.config.js
			theme.css	# 可选皮肤，不引入时为裸结构
			src/
				ChatPanel.tsx	# 单会话/会话组双模式：左轨、标题栏、消息流、输入区与设置/环境切换
				ChatSessionRail.tsx	# 会话组左轨：会话按钮纵排（旧上新下、最新贴 +）、未读圆点、新建、右键删除菜单
				ChatModelPicker.tsx	# 输入区内：模型目录下拉，思考档位为二级菜单
				icons.tsx	# 组件内置线性图标
				ChatMessageList.tsx	# 贴底跟随、回到最新、空态
				ChatMessage.tsx	# 用户/助手/摘要消息、Markdown 正文、思考折叠与复制
				ChatMarkdown.tsx	# 助手正文 Markdown：react-markdown + GFM、URL 白名单与流式光标
				ChatComposer.tsx	# Enter 发送、输入法保护、自动增高、粘贴图片
				ChatSettingsPanel.tsx	# 供应商列表与详情两级目录：模型折叠编辑、增删、密钥与模型参数；拉取只新增，缺失能力留空；保存写目录
				ChatEnvironmentPanel.tsx	# 会话组级只读环境页：工具分组、code 运行时、插件、提示词与参数
				ChatContextMeter.tsx	# 上下文占用与手动压缩
				ChatReasoning.tsx	# 思考折叠块
				ChatToolCall.tsx	# 工具卡：参数摘要、状态与结果
				modelCatalog.ts	# 供应商→模型目录、localStorage、/models 声明解析与拉取（上下文/输出上限/图片）、选中项裁剪与 ChatSettings 映射
				format.ts	# 模型目录展示用的短格式：host 与上下文窗口
				labels.ts	# 中英文案、档位名与提示文案
				context.tsx	# 文案上下文与 cx
				useChatSession.ts	# useSyncExternalStore 订阅会话快照
				useChatSettings.ts	# useSyncExternalStore 订阅设置 target，会话与会话组共用
				useChatWorkspace.ts	# useSyncExternalStore 订阅会话组快照
				useChatEnvironment.ts	# useSyncExternalStore 订阅会话组级环境源
				index.ts
				testUtils.tsx	# 真实 Agent + 假 fetch、单会话/会话组工厂、挂载与 DOM 操作
				ChatPanel.test.tsx	# 单会话兼容、会话组切换与新建追加、草稿隔离、空会话清理与删除规则
				ChatSessionRail.test.tsx	# 左轨纵排、未读圆点、+、菜单关闭与贴边定位
				modelCatalog.test.ts
		trace-inspector/	# @rikka-agentjs/trace-inspector：轨迹面板
			package.json
			tsconfig.json
			vite.config.js
			vitest.config.js
			theme.css
			src/
				TracePanel.tsx	# 轮次/步/工具三级视图、来源、用量、压缩与原始 wire
				labels.ts
				index.ts
				testUtils.tsx
				TracePanel.test.tsx
		page-agent/	# rikka-agentjs：入口
			package.json
			tsconfig.json
			vite.config.js
			vite.demo.config.js	# IIFE demo 构建，不发布为包
			vitest.config.js
			src/
				PageAgent.ts	# Agent + 浏览器插件组合
				PageAgent.test.ts	# 组合、工具注入与插件顺序
				demo.ts	# 最小输入与状态界面，注入页面即用
				env.d.ts	# window 全局
				index.ts	# 公开入口：Agent + browser
	demos/
		README.md
		chat/	# 纯对话 UI 演示：单页挂载会话组 ChatPanel，种子对话与本地 SSE 假传输
			README.md
			preview.png	# 实施后的宽版截图
			vite.config.ts	# SDK 源码的 esbuild target 覆盖与 react dedupe
			src/
				App.tsx	# 唯一页面结构，只渲染 ChatPanel
				main.tsx	# React 挂载与 theme.css 引入
				styles.css	# 页面底板与 760px 居中列
				demo/
					messages.ts	# 种子对话：Markdown 正文、思考块与工具卡
					session.ts	# 会话组工厂、演示 Agent、模型能力与设置桥接；仅首个会话带种子
					transport.ts	# 本地假传输：脚本化 SSE 与 JSON
		sokoban/	# React + Vite 推箱子，内置 AI 助手：原生工具直驱游戏，不启用浏览器插件
			README.md
			vite.config.ts
			src/
				agent/
					agent.ts	# createSokobanAgent：系统提示词、模型能力与单轮步数上限
					settings.ts	# 模型配置的本地读写与首次占位值
					tools.ts	# get_state、move、undo、restart、load_level
				components/
					ChatSidebar.tsx	# 接入 ChatPanel 与 ChatSession，并在应用设置时写回本地
					Board.tsx	# 棋盘渲染
				game/
					store.ts	# SokobanStore：状态、撤销、关卡切换与 ASCII 局面
	scripts/
		build-libs.js
		parallel-task.js
```

---

请使用`tab`
