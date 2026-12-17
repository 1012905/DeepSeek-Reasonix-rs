# 文件索引

reasonix-adapter 是 agent-tui 与 Reasonix Studio host 之间的独立适配器：对前端讲协议 v2，对 host 讲 loopback HTTP + SSE，自己不持有会话，只维护已附着会话的投影

```text
reasonix-adapter/
	Cargo.toml
	README.md
	docs/
		INDEX.md
		architecture.md
		host-control.md	# host 发现、控制通道、租约与多客户端共存契约（两仓正文同一份）
	scripts/
		build-windows-x64.sh
	src/
		main.rs	# CLI、日志
		lib.rs
		config.rs
		error.rs	# ErrorCode 与 AdapterError（可重试、会话/回合归因）
		adapter.rs	# 分派、能力与 limits、上行附件存储、LinkMode 状态机、让位/接管、挂起、供应商管理入口
		blobs.rs	# 上行附件收块：前端 id、offset 接续、sha256 核对、按引用取回
		host.rs	# host 子进程：握手校验、stdin 租约、stderr 尾
		process.rs	# 接管时等旧 host 退出，超时强制结束
		link.rs	# Windows：host 按父进程分组、监听端口、内存 64-hex 扫描与探活
		transport/
			mod.rs
			stdio.rs	# stdin 读线程、三源 select、单 writer；BrokenPipe 当正常退出
		protocol/
			mod.rs
			jsonrpc.rs	# 2.0 信封、错误码、严格解码
			types.rs	# 方法参数/结果、id 与能力集
			events.rs	# AdapterEvent、EventNotification、ContentBlock
			ui.rs	# 请求形状与取消原因
			status.rs	# todos、子代理、状态字段、目标快照、压缩三态
		reasonix/
			mod.rs
			client.rs	# HTTP、壳 id 绑定与解析、历史分页、prompt/模型/审批、/attachments、/status 的 goal 快照与四个目标方法、provider 管理路由
			manage.rs	# /providers 目录与协议、entry ↔ ProviderSpec、保存差异合并、probe 应答
			runtime.rs	# 会话操作、attach/rebind/重建、SSE 订阅与快照刷新、prompt 附件落宿主并拼 `@ref`
			projection.rs	# 历史折叠（跳过宿主续跑消息）、live 映射、前缀去重、附件回显、回放序号、目标快照（仅在变化时发）
			event_sink.rs	# 每会话暂停/背压，4 MiB 溢出触发重建
			sse.rs	# 解析、45 s 静默判死、带 Last-Event-ID 重连、缺口上报
			wire.rs	# 宿主 DTO，camelCase 只到这里
			error.rs	# 宿主错误 → AdapterError
		bin/
			fake_studio_host.rs	# 夹具 host：fixture 路由、SSE 脚本、loopback 门、请求日志
	tests/
		common/
			mod.rs	# FakeHost 与 AdapterProcess
		stdio.rs	# 握手/退出、列表/新建、附着/发送/打断、模型/权限/压缩、-32011、非法 cursor、放弃审批
		attachments.rs	# blob.put 分块/校验、附件落宿主并拼 `@ref`、回显与缺失引用拒绝
		goal.rs	# 目标快照阶段与进度、四方法路由、宿主未改动与预算参数的业务错误
		providers.rs	# 供应商 support/list、新建、删除、probe 候选与 warning、403 写禁用、model.save 未声明
		session_list.rs	# /tree 合并与按路径附着
		resilience.rs	# 序号缺口重建与 flow 暂停
		rebind.rs	# 换 host 保留会话并重连
		host.rs	# 启动失败与 stderr 尾巴
```
