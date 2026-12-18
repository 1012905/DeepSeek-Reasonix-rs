# Rikka AgentJS · 需求文档

设计中

## 1. 定位

通用 Web AI Agent SDK：在 Web 应用内提供会话式 agent 循环、工具注册、代码模式、上下文注入、审批与可订阅状态；不做浏览器自动化专用包或 UI 组件库

## 2. 目标

- 标准 messages 的会话式 agent：一条用户消息一轮，无工具调用即结束
- 工具单一定义，native/code 同源；code mode 在 Worker 跑模型写的 JavaScript，工具经 RPC 回宿主
- 完整 snapshot 与事件、headless，含上下文注入、压缩、审批、中止、错误分类、用量

## 3. 非目标

- 多 agent 编排、后台任务、定时调度
- 非 OpenAI 兼容协议

## 4. 包结构

包名省略前缀 `@rikka-agentjs/`；UI 三包（chat-core、chat-react、trace-inspector）为可选层，不影响 `agent` 行为

`llms` 传输与重试；`code-runtime` CodeRuntime 接口与 Worker；`agent` 会话、工具、循环、上下文、压缩、审批、snapshot、轨迹（依赖 llms、code-runtime）；`browser` controller、DOM 工具、提示词、mask；`react` hooks；`chat-core` 会话组；`chat-react` 聊天面板；`trace-inspector` 轨迹面板；`rikka-agentjs` = Agent + browser

## 5. 核心概念

Agent 会话；Turn 一轮；Presentation 工具呈现；Tool 宿主能力；Plugin 提示词/工具/上下文；CodeRuntime 程序运行时；Snapshot 快照；Approval 危险确认；Compression 旧轮次摘要

## 6. LLM 层

### 6.1 配置

```ts
LLMConfig: baseURL,model,apiKey?,headers?,customFetch?,transformRequestBody?,transformResponse?,idleTimeoutMs?,retry?{maxRetries,baseDelayMs,maxDelayMs,respectRetryAfter},capabilities?,reasoning?
ModelCapabilities: tools,streaming,reasoning,namedToolChoice,contextWindow,vision,replayReasoning?
```

- `capabilities` 构造 Agent 时必填，缺失且用到工具、流式或压缩即报错
- `vision:false` 时含图片即 `CONFIG_ERROR`，`send()`、`initialMessages` 与 `setLLM`/`updateLLM` 均校验
- `contextWindow` 由宿主声明
- `reasoning` 非空写入 `reasoning_effort`，空串或缺省不发；`replayReasoning` 开启时历史 `reasoning` 以 `reasoning_content` 回传
- 默认 `idleTimeoutMs` 300000、`maxRetries` 2、`baseDelayMs` 500、`maxDelayMs` 8000、`respectRetryAfter` true
- `generation` 只在显式给出时发送；`apiKey` 不进日志与错误，`customFetch` 供同源代理

### 6.2 请求与响应

```ts
ChatRequest: messages,tools?,toolChoice?,generation?,signal?
ChatResponse: message,finishReason,usage,rawRequest?,rawResponse?
```

- `chat()` 与 `stream()` 返回同样的 `ChatResponse`，后者经 `onEvent` 派增量
- user content 为字符串或 part 数组；image 映射 `image_url`（`detail` 透传），`mimeType` 仅供展示与估算；`file` part 报 `CONFIG_ERROR`
- LLM 只做传输，工具参数保留 JSON 字符串由 Agent 解析；纯文本结束正常，支持多个 `tool_calls`
- `finishReason` 与解析对齐：声明 tool_calls 却无可解析调用归 stop，反之归 tool_calls
- `Usage` 含 prompt、completion、total、cached、reasoning

### 6.3 流式

- 走 SSE，事件为 `text-delta`、`reasoning-delta`、`tool-call-delta`、`usage`、`finish`，结束后组装完整 message 与 tool_calls；首个 delta 后失败不重试，`idleTimeoutMs` 只按模型输出重置

### 6.4 重试与超时

- 可重试：网络、429、5xx、首 delta 前的流错误；不可重试：鉴权、上下文超长、内容过滤、响应格式、中止
- 指数退避加抖动，`respectRetryAfter` 开启时优先读 `Retry-After`；`idleTimeoutMs` 是唯一超时，从请求发出计模型静默，响应头、心跳、空帧与 usage 都不重置；静默超时不自动重试

### 6.5 错误分类

```text
NETWORK_ERROR / RATE_LIMIT / SERVER_ERROR   网络、429、5xx，可重试
STREAM_ERROR   流解析失败，首 delta 前可重试
AUTH_ERROR / CONTEXT_LENGTH / CONTENT_FILTER / INVALID_RESPONSE / CONFIG_ERROR / ABORTED   不可重试
```

## 7. Agent 运行时

### 7.1 消息

```ts
AgentMessage: system{content,source?:'compression'} | user{content} | assistant{content,toolCalls?,reasoning?,interrupted?} | tool{toolCallId,content,isError?}   // 均含 id、createdAt
ToolCall: id,name,arguments:string
```

- `initialMessages` 恢复会话，缺失 id 补齐；`reset()` 清空 messages 与用量；messages 全 JSON 可序列化
- 中止或中途失败时已生成文本以 `interrupted:true` 保留，只有思考的草稿不落库
- `Agent` 不写 localStorage、不做分支树；多会话与持久化由 chat-core 与宿主存储负责

### 7.2 配置

```ts
AgentConfig: llm,systemPrompt?,tools?,plugins?,contexts?,presentation?,codeRuntime?,maxStepsPerTurn?,stream?,approve?,compression?,generation?,initialMessages?
AgentPlugin: name,systemPrompt?,tools?,context?,setup?,dispose?
ContextSource: label,provide
```

- `presentation` 固定会话级，`code` 必须给 `codeRuntime`；工具重名报错
- `maxStepsPerTurn` 默认 24，按 LLM 调用计，一次调用的多个 tool_calls 计一步
- `stream` 默认 true，`streaming:false` 时退回非流式；`generation` 未给出不下发

### 7.3 Turn 循环

```text
send(input): 校验 idle、未 disposed、文本非空、图片 url 与 vision
  追加 user message，新 turnId，running
  for step in 0..maxStepsPerTurn:
    prompt = 基础+插件+code SDK+上下文 → chat/stream → 追加 assistant
    无 tool_calls → idle，lastTurn=completed
    否则逐 call：解析 → 校验 schema → destructive 走 approve → 执行 → 追加 tool message（错误标 isError）
  超限 → idle，lastTurn=max-steps
```

- 工具错误回传，不终止本轮；调用默认串行
- `stop()` 中止本轮（LLM、工具、程序、取图）；`regenerate()` 同入口但不追加 user 消息
- 预检查抛错；运行期错误写入 `lastTurn` 与 snapshot

### 7.4 工具

```ts
Tool: description,inputSchema,outputSchema?,execute(args,ctx),destructive?,readOnly?
ToolContext: signal,callId
ToolOutput: content?,value?
```

- native 模型看 `content`（缺省序列化 `value`），code 程序拿 `value`（缺省回退 `content`）；抛异常转 `isError` 结果
- `destructive` 只触发审批；事务与并发由宿主处理

### 7.5 审批

- `destructive` 工具前调 `approve`，未提供直接执行；等待期写 `pendingApproval` 并派 `approval`
- 拒绝写 `isError` 结果 `User denied execution`；`stop()` 中止审批；不内置“总是允许”

### 7.6 Snapshot 与事件

```ts
AgentSnapshot: status,messages,streaming{messageId,text,reasoning?}?,activity,pendingApproval,usage,context,lastTurn,model,error
ContextUsage: estimatedTokens,contextWindow,ratio,threshold,turns,compressible,byRole
AgentActivity: thinking|executing{tool,args}|executed{tool,args,durationMs,isError}|retrying{attempt,maxAttempts}|compressing|warning{message}|error{message}
```

- snapshot 不可变，先更新状态再派发事件
- 事件：`change` `stream` `activity` `approval` `toolcall` `toolresult` `modelchange` `turnstart` `turnend` `llmrequest` `llmresponse` `compression` `dispose`
- `stream` 带增量；`stream`、`toolcall`、`toolresult` 带 `turnId`/`stepId`，嵌套带 `parentId`；`llmrequest` 带提示词分段，`llmresponse` 带 usage、finishReason 与耗时
- `lastTurn.stopReason` 为 completed/stopped/max-steps/error，`message` 取最后 assistant 文本或错误；中止时补 `isError` tool 结果

### 7.7 上下文

- 系统提示词每次调用重建、不入 messages；顺序为基础 → 插件 → code SDK → 动态上下文，静态在前保前缀缓存
- 动态上下文来自 `contexts` 与插件，按声明顺序拼接；每段带 `source`/`label`（插件取 `name`），组装结果含文本与分段供轨迹

### 7.8 压缩

```ts
agent.compress({force?,keepRecentTurns?}), agent.setCompression({threshold?,keepRecentTurns?})
```

- 触发：`estimatedTokens` 超 `contextWindow*threshold`（默认 0.8），每次组装提示词后判定
- 保留最近 `keepRecentTurns`（默认 2）个完整轮次，更早的用主模型无工具摘要，写成 `source:'compression'` 的 system 消息置顶
- 摘要不带图片，只按完整轮次切分；失败退化为丢最旧轮次并警告，无可丢返回 `changed:false`
- `compress()` 仅 idle，`force` 可低于阈值；`archived` 为不进上下文的原文

### 7.9 模型与参数热更新

```ts
setLLM(config:LLMConfig|LLM), updateLLM(patch), setGeneration(gen?), setReasoning(reasoning?)
```

- 四者只在两轮之间调用，运行中抛 `AgentBusyError`，成功后更新 `snapshot.model` 并派 `modelchange`
- `setLLM` 换完整配置（带 capabilities）并保留 messages，换接口地址只能用它；`updateLLM` 原地补丁，其余字段保持
- 能力校验：历史含 tool_calls 或 code 模式要求 `tools:true`，含图片要求 `vision:true`；窗口变小则下一轮前压缩
- `setGeneration(undefined)` 清除生成参数，`setReasoning('')` 不下发思考字段

### 7.10 会话编辑

```ts
rewind(messageId), regenerate():Promise<TurnResult>, replaceMessages(messages,{usage?}?)
```

- 三者要求 idle 且未 dispose，运行中抛 `AgentBusyError`，都清空 `lastTurn`、`error`、`streaming`
- `rewind` 删目标消息及之后，尾部 tool 组残缺时连同 assistant 丢弃
- `regenerate` 从最后一条 user 消息截断重跑，无 user 消息抛 `AgentError`
- `replaceMessages` 整体替换、缺 id 补齐、残缺 tool 组同 rewind，含图片或 tool_calls 校验能力
- usage 只在 `replaceMessages` 未传时归零；被摘要替代的 id 不存在时 rewind 抛 `AgentError`；不支持分支树

### 7.11 轨迹

- `agent.trace` 为 turn → step → tool 三级只读结构，`subscribeTrace` 单独订阅，不进 snapshot；`trace{enabled,captureRaw,maxTurns,maxBytesPerStep}` 默认开启、保留 20 轮、不抓原文、单步 256KB
- step 存提示词分段、messages、工具数与响应；tool 由 toolcall/toolresult 成对维护，嵌套带 `parentId`；reset/rewind/regenerate/replaceMessages 清空

## 8. Code mode

### 8.1 呈现

- `presentation:'code'` 未启用 `files` 时只发 `run_code`；启用 `files` 时加 `run` 与 8 个 `file_*`，其余只作 binding
- 系统提示词新增静态 SDK 段，由工具定义生成；`run`/`run_code` 不出现在绑定；`native` 发全部 schema

### 8.2 run_code

- 参数 `{code,description}`：`code` 为支持顶层 `await` 的 JavaScript，`description` 为 5–10 词摘要
- 程序用 `await tools.name(args)` 调工具，参数与返回值须可 JSON 序列化；失败抛 `ToolCallError`（含 `toolName`、`message`）

### 8.3 生成的 SDK

- 由工具定义纯函数生成，工具名排序、字节稳定；TS 声明只作文档，程序写无类型注解的 JavaScript
- 含 `declare const tools`、`inspect`、`ToolCallError`；启用 `files` 时加 `file_*`、`declare const args` 与虚拟文件说明；返回类型优先取 `outputSchema`，缺失为 `unknown`
- 说明写明批量调用、只看 `inspect` 的结果、中间值不出程序

### 8.4 嵌套调用

- 每次嵌套独立 sub-call id，派 toolcall/toolresult；只有外层日志与结果进 messages
- 嵌套走同一套校验、审批与错误处理，默认串行

### 8.5 输出

- `inspect(...values)` 写输出，`console.log`/`console.error` 自动捕获，外层结果内容为日志拼接
- 无输出返回 `(run_code completed with no output)`；超限返回 `output-limit` 并标记 `outputTruncated`

### 8.6 限额

| 项 | 默认 | 上限 |
| --- | --- | --- |
| 程序体大小 | 128 KiB | 128 KiB |
| run args | 128 KiB | 128 KiB |
| 执行时长 | 30 s | 120 s |
| 嵌套工具调用次数 | 200 | 500 |
| 输出字节 | 64 KiB | 256 KiB |
| 返回值字节 | 256 KiB | 1 MiB |

程序体与 run args 为硬顶；其余限额宿主可收紧不可超上限

### 8.7 错误

- 类型：`exception`、`timeout`、`abort`、`worker-exit`、`invalid-output`、`output-limit`、`tool-limit`、`protocol`、`sandbox-unavailable`
- 失败结果附带日志与类型供模型自修复；超时与中止立即终止 Worker

### 8.8 状态

- 每次 `run_code` 用全新 Worker，per-call 状态，程序间不共享；`retainsState` 固定 false

### 8.9 审批

- 嵌套 `destructive` 逐个走 `approve`，程序在 RPC 处等待，等待不计入执行超时
- 拒绝抛 `ToolCallError`，未捕获则整次失败；`stop()` 终止 Worker 并中止审批

### 8.10 虚拟文件

- 仅 `presentation:'code'` 且配置 `files` 启用，native 报错；扁平文件表，文件名 `^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`
- 默认限额：单文件 10 MiB、100 个文件、总量 500 MiB
- 工具：`file_write`、`file_read`、`file_edit`、`file_delete`、`file_rename`、`file_grep`、`file_ls`、`file_check_js`，可直调也作 `tools.file_*`；`run({path,args})` 读文件后新沙箱执行，`file_check_js` 与 `run` 共用编译路径
- 文件跨轮保留，压缩不影响；`reset` 清空，rewind/regenerate/replaceMessages 不回滚
- `VirtualFilesConfig: storage,maxFileBytes,maxFiles,maxTotalBytes`；storage 懒加载、每 Agent 一份，变更先存快照
- `file_read` 默认 200 行 / 16 KiB，`file_grep` 100 条上限 200，`file_edit` 精确替换，`oldText` 唯一除非 `replaceAll`

## 9. CodeRuntime

```ts
CodeRuntime: language:'javascript',isolation:'inline'|'worker',retainsState,run(request),release?(owner),dispose()
CodeRunRequest: program,bindings,signal?,timeoutMs?,limits?{maxToolCalls,maxOutputBytes,maxValueBytes},args?
CodeRunResult: value?,output:{type:'text',text}[],outputTruncated?,error?:{kind,message}
```

- `InlineCodeRuntime` 用 `AsyncFunction` 同线程，仅 Node 与测试；`WorkerCodeRuntime` 每次新建 Worker，结束终止
- 可注入 `workerFactory`，SDK 提供默认入口
- 协议：host→worker `run{code,bindings,limits,args?}`；worker→host `tool{id,name,args}`；host→worker `tool-result{id,value}`/`tool-error{id,message}`；worker→host `log{text}`/`done{value}`/`error{kind,message}`
- 工具桥只传 JSON，不可序列化按 `invalid-output` 失败；Worker 不是硬安全边界，生成代码按不可信输入处理

## 10. 浏览器插件

- `createBrowserPlugin(config)` 返回 `{name,systemPrompt,tools,context,setup,dispose}`
- 工具：`click_element_by_index`、`input_text`、`select_dropdown_option`、`scroll`、`scroll_horizontally`、`wait`、实验性 `execute_javascript`
- 配置：`enableTools`（默认 true，关闭后只留提示词与页面上下文）、`enableExecuteJavascript`、`enableMask`（默认 false）、`transformPageContent`（脱敏改写），其余透传 `PageControllerConfig`
- `context` 输出 `<browser_state>`；提示词保留浏览器规则；mask 订阅 `snapshot.status` 装卸
- `PageAgent` = `Agent` + browser 插件

## 11. React

- `useAgent(agent)` 返回 `snapshot` 与 `send`、`stop`、`setLLM`、`reset`，基于 `useSyncExternalStore`，不引入状态库
- 动作函数引用稳定，snapshot 引用两次提交间不变；`useAgentSelector` 默认 `Object.is`，选择对象时须传比较
- SSR 安全：顶层不访问 window，`getServerSnapshot` 返回当前 snapshot；react 为 peer，要求 18 及以上

## 12. 聊天 UI 支撑层

`ChatWorkspaceStore` 管多条 `ChatSession` 与选中，持有会话组全局设置，宿主用 `createSession` 工厂注入 Agent

- 一会话一 `ChatSession`（一 Agent），会话组只派生标题、运行中、忙、未读与错误
- 设置全局，不绑当前会话，应用时同步所有会话，任一会话忙时禁用；新建会话用全局设置
- 环境页同样会话组级：取会话组统一的运行环境，不随选中会话切换；只读工具、code 运行时、插件、提示词与运行参数，不重复模型、地址、密钥与上下文窗口这些设置项
- 标题取首条用户消息前 40 字符，重命名后锁定；按最近活跃排序，越活跃越靠下，后台会话收尾置未读、按钮右上角显示圆点并移到最下
- 关闭成对释放 `ChatSession` 与 `Agent`；`ChatWorkspaceStore` 按注入的 `storage` 负责装载、自动保存与删除
- `ChatStorage` 只读写索引与单会话记录：索引含 `activeId`、全局设置与会话 id；记录含消息、用量、标题、时间与未读；密钥不落盘
- `hydrate()` 在创建会话或挂载 UI 前调用，没有记录时补一个空会话；`flush()` 取消防抖并立即写完，自动保存只在会话 idle 且不忙时执行
- 内置内存、localStorage 与 IndexedDB 适配器；图片以 data URL 留在 messages，含图片的历史应使用 IndexedDB 或宿主后端
- IndexedDB 适配器读索引时按 `session:*` 键补扫，索引丢失或漏项仍能恢复正文

`ChatPanel` 支持 `session`/`workspace` 入参

- `session` 模式单会话左轨，无列表与 `+`；`workspace` 模式左轨纵向会话按钮（旧上新下、最新的紧贴 `+`），`+` 在末尾，设置与环境固定底部
- 切换按 `activeId` 重挂对话主体，面板与左轨不重建，草稿留在 `ChatSession`；空会话（无消息、草稿、附件且不忙）在切换、点 `+`、开设置时清理，至少留一个，右键只提供删除
- 设置面板管理模型目录：供应商列表进详情，详情里的模型逐条折叠；保存只写目录，当前会话用哪个模型由输入区的模型菜单选用，选用时把目录项（含温度与能力位）映射成 `ChatSettings`
- 拉取只新增，按 `/models` 声明回填上下文窗口、最大输出与图片输入，未声明的留空；`models` 附加列表与已弃用条目不纳入
- `ChatPanel` 的 `fetchImpl` 交给设置面板拉模型用，默认全局 fetch；桌面宿主可注入走 Rust 的 transport 绕开 WebView CORS

## 13. 测试

- `npm test` 不依赖真实 API，覆盖 LLM、Agent、code mode、Worker、浏览器与 UI 层；真实 API 测试在 `test:live`，无 key 跳过
