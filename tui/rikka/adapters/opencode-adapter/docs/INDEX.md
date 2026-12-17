# 文件索引

opencode-adapter 是 OpenCode 的适配器：Node 单进程在 stdio 上说 agent-tui 线协议，经 @opencode/client 连本地服务，把会话、事件与审批翻成统一事件流

## 供应商管理

供应商屏的四个方法由 `src/opencode/manage.ts` 编排：`providers.list` 合并 `config.get`、`provider.list`、`model.list`、`integration.list`；`provider.save` / `provider.remove` 直接编辑 `opencode.json(c)`，按字段级 diff 写回定义该供应商的最高优先级可写层，新增写全局；API Key 走 `credential`，不落配置文件。`provider.probe` 按协议请求 `<base_url>/models`，密钥顺序是草稿 > 已存凭据 > 配置 `env`。系统层只读，reload 超时会恢复原文本。设计与验收见 `docs/provider-management.md`

## 注入面

MCP 与技能根的注入由 `src/opencode/{mcp,skills}.ts` 落地，`src/rpc/inject.ts` 声明能力与参数校验

- MCP：`mcp.list` 读 `client.mcp.list` 的 `name/status/title`，再按适配器记账里的 id 过滤，用户自配的服务器不进投影，工具数报不出就省略；`mcp.apply` 按**适配器自己的记账**做差异，只增删自己注入过的那一份——`GET /api/mcp` 的行没有来源标记，按它做差异会把用户自己配的服务器删掉。删除失败保留记账，下一次对齐重试。集合只在 opencode 进程内存里，服务重启即失效，所以重连后按上一次清单补一遍
- MCP 集合按目录生效：没有会话时以进程 cwd 为准（与 `session.create` 的默认一致）。`sse` 传输 opencode 没有对应配置，直接按参数错误拒
- 技能：只声明 `skills.mount`。`skill.mount` 把根写进全局 `opencode.json(c)` 的 `skills` 数组（只改全局层 + reload 校验 + 回滚，注释保留），目录被 watch 后自动重扫；写技能内容（`skill.save` / `skill.remove` / `skill.enabled`）opencode 没有对应通道，一律以能力不可用回绝——技能就是文件，由前端落盘后挂根
- `skills.list` 补 `path` 与 `injected`：落在挂过的根下即视为注入的那一份；`scope` 与开关 opencode 报不出，省略不编

## 子代理

opencode 的子代理跑在自己的会话里，父会话只有一次 `subagent`/`task` 调用。适配器把子会话的活动挂回那张卡，前端只按归属画树：

- 认子会话：`session.created` 带 `parentID`，只认直接子会话；孙代理只记账不转发（树最多两级）
- 认父调用：优先用工具结果 metadata 里的 `sessionId`；实时里子会话先到，就在在途调用里按 `subagent_type`/`agent` 匹配，再退到最近一个未绑的 `subagent`/`task` 调用。先兜底绑过、之后 metadata 指到另一张卡的，改绑并重发一次声明，前端以后者为准
- 子工具名：`called` 帧不带 name，名字只在先到的 `input.started` 里，所以那一帧也要转发；缺帧时退回占位名
- 转发：工具调用与结果包成 `delegated`，父卡折叠行的进度用 `tool_progress`（`3. read README.md`）；文本、思考与子会话的回合边界都不上树
- 回放：`session.list({parentID})` 列子会话，按 metadata 或「创建时刻落进调用时间窗」对回父调用；未结束的调用不设时间上界，窗口叠加时认最近一次。水合把归属记回会话状态，附着之后到达的子活动照样挂得上
- 重连：`resetSession` 连子代理那几张表一起清，旧绑定不会让重建后的 `bindChild` 早退
- 归属认不出来时宁可不挂：事件丢掉，不猜父子关系；父卡已经不在了的 `delegated` 由前端按顶层落地

## 断连

连接层是常驻循环：连上→投递事件→掉了就退避重连，永不放弃，进程不为断连退出。适配器在这条循环上叠了三层表现：

- 断连 1s 后挂起（`interaction.suspend`），前端盖浮层；恢复即 `resume`
- 断连满 60s 仍未恢复，发 `interaction.exit`，由用户确认后退出——浮起是全模态的，得留这个出口；真在对话框上等到服务回来，就用 id 匹配的 `resume` 把请求撤回
- 重连成功先重建再投递事件：清 `hydrated`、从 seq 1 重排、发 `stream_rebuilt` 让前端丢掉旧投影；重建赶上被掐断的回合时补 `turn_failed{cancelled}`，服务端还在跑的回合不补

`@opencode/client` 的订阅没有游标，断连期间的事件补不回来，只能靠重建历史补齐，所以恢复必然走这一趟。

服务不在跑就自己拉起，这部分在 `opencode/service.ts`：先 `Service.discover` 认现成的实例，没有才 `spawn` 一条 `opencode serve --service`，轮询注册文件等它就绪；端口被注册在案的旧实例占着时，先 `Service.stop` 再重起一次。不用 `Service.ensure`，因为它固定 `detached: true` 拉起服务：Windows 上 detached 的子进程不继承 console，opencode 只能自己开一个，屏幕上就弹出可见控制台窗口；`windowsHide` 只作用在直接子进程（cmd 垫片）上，挡不住孙进程。所以 Windows 不 detach、挂在适配器 console 下，POSIX 保持 detached。命令由 `opencode/cli.ts` 按平台拼：Windows 上 npm 只装 `.cmd` 垫片，直接 spawn 跑不了，得经 `cmd /d /s /c call`，路径带空格也拆不错；POSIX 上直接跑可执行文件。CLI 没装时报"不在 PATH"，不会拖累"服务已经在跑"的情况。

```text
opencode-adapter/
	package.json
	tsconfig.json
	docs/
		INDEX.md
		provider-management.md	# 供应商管理调研、设计、分阶段实施与验收记录
	reference/	# OpenCode v2 源码（dev 2.4.5 快照）
	scripts/	# 单测与冒烟，先 build
		blobs.test.mjs	# 声明、分块、预算回收、上行收块
		cli.test.mjs	# CLI 定位与启动命令（Windows 垫片 / POSIX 执行位）
		inject.test.mjs	# 清单映射、差异幂等、状态映射、技能根合并与前缀判定
		dismiss.test.mjs	# 放弃审批/表单的结算
		effort.test.mjs	# variant 归一与换档判同
		forms.test.mjs	# 映射与答案校验
		goal.test.mjs	# 目标快照映射
		manage.test.mjs	# 供应商协议、JSONC、分层合并、保存/删除计划、探测
		preferences.test.mjs	# recent 模型解析
		prompt.test.mjs	# 投递、回显去重、空闲折算
		reconnect.test.mjs	# 重连、重建重排、被掐回合的结算
		replay.test.mjs	# 水合：图片、diff、注入、压缩
		delegation.test.mjs	# 子代理：实时挂树、孙代理不上树、回放按 metadata 与时间窗归属
		rewind.test.mjs	# 运行中拒绝、revert 三阶段、回放裁剪
		smoke.mjs	# 真实进程；SMOKE_PROMPT/SMOKE_REWIND 才跑回合
		link.smoke.mjs	# 真实进程；掐服务验挂起/恢复，SMOKE_SPAWN 验自己拉起，SMOKE_EXIT 验一分钟退出
		provider-smoke.mjs	# 隔离服务；临时 HOME/XDG 跑供应商增删改查与探测
		inject.smoke.mjs	# 隔离服务；真 stdio MCP 连上再撤，技能根写回与热扫
		tool-names.test.mjs	# 工具名与关键字段
		turns.test.mjs	# 回合归属、打断、重试去重
	src/
		main.ts	# 逐行解码、请求串行、stdout 背压
		polyfill.ts	# Node 20 缺的 Promise.withResolvers
		adapter.ts	# 组合根：握手、能力、分发、事件串行
		runtime.ts	# 顶层会话、待处理交互、上下文上限
		blobs.ts	# 声明后按块取；file 零驻留，data/http 计预算；上行附件收齐后按引用取回
		format.ts	# 计数缩写
		events/
			context.ts
			router.ts	# 时刻标记、全局分流：子代理的审批/表单上冒，工具活动交给归属模块
			session.ts	# 创建/改名/删除、模型/代理、收尾、重试
			stream.ts	# 正文与思考增量、工具四帧、迟到帧归原回合
			requests.ts	# 审批/表单的询问、回应、取消
			compaction.ts	# 压缩三态
			goal.ts	# 目标快照：插件 RPC 的 changed 翻成 goal 事件
			notices.ts	# 注入、skill/shell、inbox；goal 合成消息翻 context 注入
		forms/
			index.ts
			types.ts	# MappedForm 与映射模式
			map.ts	# FormInfo → UiRequest
			answer.ts	# 必填、范围、格式、when
			permission.ts	# 审批文案与决策
		opencode/
			cli.ts	# 找 opencode CLI，按平台拼 serve 命令（Windows 垫片走 cmd）
			mcp.ts	# MCP 注入：清单→配置、按记账做差异、状态映射与重连重放
			skills.ts	# 技能根挂载：只改全局配置的 skills 数组、reload 校验与回滚
			service.ts	# 服务发现与拉起：Windows 不 detach，避免弹出控制台
			connection.ts	# 常驻重连循环、订阅、静默看门狗
			config-store.ts	# config.get 读取、全局目录定位、JSONC 编辑、写盘、reload 等待与回滚
			provider-config.ts	# 供应商/模型分层合并、字段映射、diff 计划、删除计划
			protocols.ts	# 四个协议 id 与 package 映射、旧写法归一
			manage.ts	# providers.list / provider.save / provider.remove / provider.probe 编排
			probe.ts	# GET <base_url>/models 与三种协议鉴权、响应解析
			goal.ts	# 目标读写：RPC get、相位/轮次映射
			errors.ts	# 错误码映射
			model-catalog.ts	# 默认模型链、provider/model#variant
			preferences.ts	# 读 model.json 的 recent
		protocol/
			index.ts
			jsonrpc.ts	# 信封、错误码、解码
			manage.ts	# 供应商管理载荷类型与支持矩阵
			payloads.ts	# 载荷类型
		rpc/
			inject.ts	# mcp.list / mcp.apply / skill.mount；技能内容写入按能力不可用回绝
			index.ts
			manage.ts	# manage.support / providers.list / provider.save / remove / probe
			params.ts	# 参数校验
			session.ts	# CRUD、attach、fork、rewind
			prompt.ts	# prompt 与 skill.invoke 共用的回合入口、附件转 inline files、用户消息回显带 skills、interrupt（keep_queue 决定是否取消 inbox 项）、compact
			model.ts	# 模型/代理/档位切换
			ui.ts	# 应答与放弃，父会话归属
			goal.ts	# goal.set/pause/resume/clear：都落在插件的 /goal 命令
			misc.ts	# 命令与技能目录、补全、blob.put/blob.get、流控
		sessions/
			state.ts	# 状态字段与 variant 归一、已提交附件映射
			store.ts	# seq/回放、暂停队列、分页
			loader.ts	# 历史与待投递项水合（用户消息回填 skills）、被掐回合补失败
			rebuild.ts	# 重连后哪些会话要重建、重建前清什么
			inbox.ts	# 待投递项：enqueued 与附着补同步共用
			turns.ts	# 回合归属与开收
			blocks.ts	# 正文块与注入落点
			tool.ts	# 参数、关键字段、read/write 正文
			diffs.ts	# metadata.files → diff，截断
			history.ts	# 分页与 fork 边界
			delegation.ts	# 子代理归属：子会话认父调用、工具活动包归属、父卡过程帧
			rewind.ts	# 裁剪与 seq 重排
			system.ts	# 系统提示词上报
			usage.ts	# 用量累加
```

