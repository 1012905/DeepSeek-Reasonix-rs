# 文件索引

acp2rsjp 是 ACP 与 agent-tui 适配器协议的桥：对 ACP agent 是 client，对 agent-tui 是 adapter server；接入新 agent 只给启动命令与 profile

## 会话级 MCP 注入

只声明 `mcp.session`：`session.create` 的 `mcp` 集合翻成 `session/new` 的 `mcpServers` 一次带下去；`session.attach` 恢复未载入会话时把同一份当前清单交给 `session/load` / `session/resume`，重启后从 agent 列表捡回来的会话才不会丢工具。ACP 没有"会话开完再改集合"的方法，所以不声明 `mcp.list` / `mcp.manage`

- 传输按 agent 自报的 `agentCapabilities.mcpCapabilities` 收窄：stdio 按规范恒支持，http/sse 看声明；前端只有一份全局清单，没声明的传输跳过并记日志，缺端点、空 id、重名才按 `-32602` 拒
- `enabled: false` 的那条不下发：ACP 只有"连不连"这一维度，没有登而不连

```text
acp2rsjp/
	Cargo.toml
	README.md
	docs/
		INDEX.md
		architecture.md	# 架构：分层、线程、主循环、状态机、映射与预算
		archived/	# 归档文档：不再维护
	profiles/
		opencode.toml	# OpenCode ACP 画像
		doubao.toml	# doubao ACP 画像
	src/
		lib.rs	# 库入口：暴露 acp、bridge、protocol、adapter、profile
		main.rs	# CLI：--serve、探针、认证/登出；画像与 CLI 优先级解析
		profile.rs	# TOML 画像：命令、超时、上限、能力开关、目录别名与探测开关、会话列表来源与恢复策略、标题、认证
		acp/
			mod.rs	# 出口、错误类型与编解码辅助
			transport.rs	# 子进程、stdout 读线程、stdin 写队列；Windows PATHEXT 解析
			rpc.rs	# 信封解析、id 关联、双向请求、响应标记
			init.rs	# initialize 与能力协商；同时返回原始 JSON
			session.rs	# 会话与回合方法，含 authenticate/logout/set_title
			update.rs	# 21 个 SessionUpdate 变体分类
			answer.rs	# permission/elicitation/方法未找到的应答
		protocol/
			model.rs	# 会话、事件、内容块（工具/diff/图片/blob）、todos、状态字段、目录、MCP 清单
			methods.rs	# L0 方法参数与结果，含 blob.get/blob.put
			rpc.rs	# 严格 JSON-RPC 信封、版本、错误码
		bridge/
			diff.rs	# old/new → unified patch：行级 LCS、hunk 切分、超大退化
			content.rs	# 文本提炼、工具参数与输出裁剪
			tool.rs	# 工具调用 upsert 状态机、diff/图片去重
			image.rs	# ACP 内联 base64 → 字节、MIME、SHA-256
			plan.rs	# Plan → TodoItem
			usage.rs	# UsageUpdate → StatusField
			commands.rs	# AvailableCommand → CommandSpec
			request.rs	# elicitation → 表单字段与答案还原
			catalog.rs	# modes/configOptions → models/agents/effort；别名归一
		adapter/
			mod.rs	# 主循环、握手、分发、能力升级、并发闸门、收尾
			state.rs	# 会话表、seq、回放、待应答请求、暂停、目录来源、探测会话、图片缓存与上行附件
			emit.rs	# 事件发射、回放写入、流控缓冲
			replay.rs	# 回放条数/字节双上限与分页
			blobs.rs	# 图片解码、哈希去重、缓存淘汰、blob.get 分片；上行附件收块与 sha256 核对
			writer.rs	# stdout 单线程序列化
			clock.rs	# 本地钟与 ACP ISO 8601 时间戳换算
			jobs.rs	# ACP 阻塞控制调用：new/list/resume/load/close/delete/set_mode/set_config/set_title／探测与探测会话接手；建会话与恢复都带会话级 MCP
			probe.rs	# 启动目录探测：临时会话、config_option_update 宽限、delete 清理与首会话接手
			restore.rs	# 历史回放合成为回合：chunk 归并、工具/计划、只写回放
			session.rs	# create/list/attach/interrupt/rename/delete、ACP 列表映射、标题同步、流控、超时
			catalog.rs	# 目录方法、模型/agent/等级切换、命令列表与调用
			turn.rs	# prompt/cancel、回合状态机、附件转图片块、提示线程、并发闸门、排队
			request.rs	# permission/elicitation → ui.request、ui.response/ui.dismiss → ACP
			incoming.rs	# session/update 映射、反向请求、断线、图片入缓存
		bin/
			fake_agent.rs	# 脚本化 ACP agent：expect/on/awaitMethod/hang/raw/exit + paramsMatch
	tests/
		protocol.rs	# 握手、会话、回合、权限、超时、坏帧
		update.rs	# 全变体分类与未知变体
		conformance.rs	# 适配器端到端：L0、工具、目录、表单、图片、闸门、回放、画像
		fixtures/	# 协议、适配器与真实前端用例脚本
	tools/
		anti-doubao-sandbox/	# 豆包 CLI 注入器与沙箱删除绕过 DLL；用法见 tools/anti-doubao-sandbox/README.md
		anti-doubao-hanging/	# 豆包 CLI 收尾补丁：AnswerFinish 时补 ReplyFinish，脚本内注释即用法
```
