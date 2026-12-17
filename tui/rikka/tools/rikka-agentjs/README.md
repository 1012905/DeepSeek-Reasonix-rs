# Rikka AgentJS

通用 Web AI Agent SDK：会话循环、工具注册、native/code 两种工具呈现、上下文注入、压缩、审批与可订阅状态

浏览器能力是可选插件；React hooks 是可选接入层，SDK 本身 headless

- 需求文档：[docs/requirements.md](./docs/requirements.md)
- 文件索引：[docs/INDEX.md](./docs/INDEX.md)

## 包

| 包 | 职责 |
| --- | --- |
| `@rikka-agentjs/llms` | OpenAI 兼容 chat / stream、重试、错误分类与用量 |
| `@rikka-agentjs/agent` | 会话循环、工具、审批、压缩、snapshot 与事件 |
| `@rikka-agentjs/code-runtime` | Inline 与 Worker 代码运行时 |
| `@rikka-agentjs/browser` | DOM 工具、浏览器提示词、页面上下文与 mask |
| `@rikka-agentjs/react` | `useAgent` / `useAgentSelector` hooks |
| `@rikka-agentjs/chat-core` | headless 会话控制器：投影、草稿、动作、设置、会话组与持久化 |
| `@rikka-agentjs/chat-react` | 极简聊天 UI 与可选 `theme.css` |
| `@rikka-agentjs/trace-inspector` | 轨迹面板与可选 `theme.css` |
| `rikka-agentjs` | `PageAgent` 组合入口，重导出 `Agent` 与浏览器插件 |

## 最小示例

```ts
import { PageAgent } from 'rikka-agentjs'

const agent = new PageAgent({
	llm: {
		baseURL: 'https://your-endpoint/v1',
		model: 'your-model',
		apiKey: '...',
		capabilities: {
			tools: true,
			streaming: true,
			reasoning: false,
			namedToolChoice: true,
			contextWindow: 128_000,
			vision: false,
			replayReasoning: false,
		},
	},
	enableMask: true,
})

agent.subscribe((snapshot) => {
	console.log(snapshot.status, snapshot.activity)
})

await agent.send('点击页面上的提交按钮，并告诉我结果')
```

单独组合插件：

```ts
import { Agent } from '@rikka-agentjs/agent'
import { createBrowserPlugin } from '@rikka-agentjs/browser'

const agent = new Agent({
	llm,
	plugins: [createBrowserPlugin({ enableMask: true })],
})
```

code 模式：

```ts
import { createWorkerCodeRuntime } from '@rikka-agentjs/code-runtime'

const agent = new Agent({
	llm,
	presentation: 'code',
	codeRuntime: createWorkerCodeRuntime(),
	plugins: [createBrowserPlugin()],
})
```

可选虚拟文件：

```ts
const agent = new Agent({
	presentation: 'code',
	codeRuntime: createWorkerCodeRuntime(),
	files: {
		storage: {
			load: () => JSON.parse(localStorage.getItem('agent-files') ?? '{}'),
			save: (files) => localStorage.setItem('agent-files', JSON.stringify(files)),
		},
	},
})
```

- 文件是扁平的，无目录；默认单文件 10 MiB、100 个文件、总量 500 MiB
- 总量 500 MiB 是 SDK 默认上限；localStorage 配额通常远小于这个值，大文件请换 IndexedDB 或宿主后端
- `file_*` 可以直接调用，也可以在程序里用 `tools.file_*`
- `run({ path, args })` 执行保存的 JS 文件，`args` 以全局 `args` 注入
- 文件跨轮保留，压缩不影响；`reset` 清空，`rewind` 不回滚
- 不传 `storage` 时为纯内存；写文件后可先用 `file_check_js` 检查语法

`enableMask` 与 `enableExecuteJavascript` 默认关闭，`enableTools` 默认开启；关闭 `enableTools` 后只提供提示词与页面上下文

## 上下文占用与压缩

`snapshot.context` 给出当前占用，估算包含最近一次组装出的系统提示词：

```ts
const { context } = agent.snapshot

console.log(context.estimatedTokens, context.contextWindow, context.ratio)
console.log(context.byRole.system, context.turns, context.compressible)
```

手动压缩默认按上下文总占用（系统提示词 + 历史）判定阈值，`force` 可在阈值以下强制压缩；被摘要掉的原文通过 `archived` 返回：

```ts
const result = await agent.compress({ force: true })

console.log(result.beforeTokens, result.afterTokens, result.archived.length)

agent.setCompression({ threshold: 0.7, keepRecentTurns: 3 })
```

自动压缩在每次组装系统提示词后按总占用判定，默认阈值 0.8、保留最近 2 轮，可用 `setCompression` 调整

## 轨迹

`agent.trace` 按 turn / step / tool 三级记录，与 snapshot 分离，超出保留轮数丢弃最旧：

```ts
const agent = new Agent({ llm, trace: { captureRaw: true } })

agent.subscribeTrace((trace) => {
	console.log(trace.turns.at(-1)?.steps.at(-1)?.response?.usage)
})

const step = agent.trace.turns[0]?.steps[0]
console.log(step?.prompt.segments, step?.toolCalls)
```

`captureRaw` 开启后保留 wire 原文（流式为原始 SSE），单步请求与响应原文合计超过 `maxBytesPerStep` 截断并置 `truncated`；`trace.enabled: false` 时不留任何记录

## React 接入

`@rikka-agentjs/react` 基于 `useSyncExternalStore`，不打包 React 与样式；React 作为 peer 依赖，要求 18 及以上

native 工具：

```tsx
import { Agent } from '@rikka-agentjs/agent'
import { useAgent, useAgentSelector } from '@rikka-agentjs/react'

const agent = new Agent({ llm, tools })

function Chat() {
	const { snapshot, send, stop, reset } = useAgent(agent)
	const status = useAgentSelector(agent, (s) => s.status)

	return (
		<div>
			<p>{status}</p>
			<ul>
				{snapshot.messages.map((message) => (
					<li key={message.id}>
						{message.role}: {message.content}
					</li>
				))}
			</ul>
			<button disabled={status === 'running'} onClick={() => void send('你好')}>
				发送
			</button>
			<button onClick={stop}>停止</button>
			<button onClick={reset}>清空</button>
		</div>
	)
}
```

code 模式只替换 Agent 的创建方式，hooks 不变：

```tsx
import { createWorkerCodeRuntime } from '@rikka-agentjs/code-runtime'

const agent = new Agent({
	llm,
	presentation: 'code',
	codeRuntime: createWorkerCodeRuntime(),
})
```

- `useAgent` 返回稳定引用的 `send` / `stop` / `setLLM` / `updateLLM` / `setGeneration` / `setReasoning` / `regenerate` / `rewind` / `replaceMessages` / `compress` / `setCompression` / `reset`；`snapshot` 引用在两次提交之间不变
- `useAgentSelector` 默认用 `Object.is` 比较；选择对象时传第三个参数自定义比较，否则每次快照都会触发渲染
- SSR 安全：模块顶层不访问 `window`，服务端渲染使用 `getServerSnapshot`
- 会改动会话或模型的动作在 running 时抛 `AgentBusyError`，UI 可按 `status` 禁用

## 聊天 UI

`@rikka-agentjs/chat-react` 提供完整聊天面板，`@rikka-agentjs/chat-core` 是无 React 的会话控制器，`@rikka-agentjs/trace-inspector` 是独立的轨迹面板

```tsx
import { ChatSession } from '@rikka-agentjs/chat-core'
import { ChatPanel } from '@rikka-agentjs/chat-react'
import '@rikka-agentjs/chat-react/theme.css'

const session = new ChatSession({ agent })

export function App() {
	return <ChatPanel session={session} />
}
```

多会话用一个会话一个 `ChatSession`，由 `ChatWorkspaceStore` 管实例与选中；Agent 工厂由宿主提供

```ts
import { ChatSession, ChatWorkspaceStore } from '@rikka-agentjs/chat-core'

// createAgent 是宿主自己的工厂，按 settings 注入工具、提示词与 transport
const workspace = new ChatWorkspaceStore({
	createSession: ({ settings }) => new ChatSession({ agent: createAgent(settings) }),
})

const first = workspace.create()
workspace.create() // 使用会话组全局设置
workspace.select(first.id)
workspace.settings.applySettings({ baseURL: 'https://api.example.com/v1', model: 'chat-model' })

// React 侧直接挂会话组
// <ChatPanel workspace={workspace} />
```

- 设置按会话组全局：新建会话使用当前全局设置，`workspace.settings.applySettings` 同步应用到所有会话；设置页不依赖选中会话与运行状态
- `ChatPanel` 传 `workspace` 即进入会话组 UI：左轨纵向排列会话按钮，越新的会话越靠下、最新的紧贴 `+` 上方，一个会话一个 `chat` 图标，`+` 在列表末尾，右键只提供删除；只剩一个会话或空会话时删除禁用，空会话在切换、新建或打开设置/环境页时自动清理
- 传 `session` 仍是单会话模式，不出现会话列表与 `+`；`workspace` 模式挂载时为空会自动创建首个会话
- 列表状态含标题、运行中、忙、未读与错误，未读会话在左轨按钮右上角显示圆点；按最近活跃排序，最近活跃的排在最下
- 关闭会话成对释放 `ChatSession` 与 `Agent`，在途请求随之中止；`ChatWorkspaceStore` 按注入的 `storage` 自动保存与恢复
- 不引 `theme.css` 时只有结构，`rk-chat__*` 类名与 `data-*` 状态可被完全接管；主题变量为 `--rk-*`
- 设置与环境都是会话组级：环境页取会话组统一运行环境，不随选中会话切换，也不重复模型、地址、密钥与上下文窗口（这些只在设置与输入区）
- 助手正文按 Markdown 渲染（GFM 表格、任务列表、删除线、自动链接与脚注），用户消息、思考块与工具结果保持纯文本；不提供关闭开关
- 标题栏只留标题与右上角清空按钮；输入区含模型名与思考档位，输入框下方右侧是压缩按钮与上下文占用；设置面板按供应商 → 模型两级管理，供应商存地址与唯一 Bearer 密钥，模型存上下文、输出上限、图片输入、推理档位、思考回传、温度与工具调用/流式/具名工具选择；面板只维护目录，当前会话用哪个模型由输入区的模型菜单切换
- 模型目录与密钥由 `chat-react` 的 UI 存储保存（默认 localStorage，可注入 `ModelCatalogStore`），支持增删供应商/模型与从 `/models` 拉取（只新增，按声明回填上下文、输出上限与图片，缺失留空），不进 Agent 快照；应用时映射成 `ChatSettings`
- 密钥不进快照：`applySettings({ apiKey })` 只在应用时读取，`undefined` 沿用当前密钥、`null` 明确不带密钥；同一接口地址内换模型或能力位走原地更新，不丢密钥与 transport；换地址时用 `buildLLM` 接管 transport，`getApiKey` / `onApiKeyChange` 负责存取，清除密钥时回调空串；会话组同样有 `onApiKeyChange`，无会话时先应用的密钥由它落地
- 交互包含粘贴图片、输入法保护、Shift + Enter 换行、贴底自动滚动、编辑后重发、可重试错误与手动压缩
- 轨迹面板独立使用：`<TracePanel agent={agent} />`，同样按需引入 `@rikka-agentjs/trace-inspector/theme.css`

### 会话持久化

`ChatWorkspaceStore` 接受可注入的 `ChatStorage`，自动保存消息、累计用量、标题、时间与未读；`ChatPanel` 不需要改动

```ts
import { ChatWorkspaceStore, createIndexedDBChatStorage } from '@rikka-agentjs/chat-core'

const workspace = new ChatWorkspaceStore({
	storage: createIndexedDBChatStorage(),
	// createSession 是宿主工厂，需把 messages / usage 交给 Agent
	createSession: ({ settings, messages, usage }) => createSession(settings, messages, usage),
})

await workspace.hydrate() // 必须在挂载 ChatPanel 之前
window.addEventListener('pagehide', () => void workspace.flush())
```

- 只在会话 `idle` 且不忙时写入，运行中的半轮工具调用不会落盘；`flush()` 取消防抖并立即写完
- `createSession` 还会收到会话 `id`；宿主可用它给虚拟文件、临时目录等会话级资源命名
- 内置 `MemoryChatStorage`、`createLocalStorageChatStorage()` 与 `createIndexedDBChatStorage()`；自定义后端实现五个 `ChatStorage` 方法
- 密钥不进存储；图片以 data URL 留在 messages，含图片的历史用 IndexedDB 或宿主后端
- 索引版本或结构损坏抛出 `ChatStorageError`，装载失败时不会自动保存覆盖旧数据；单条会话记录损坏会跳过并上报

## Demo

```powershell
npm run build:demo --workspace=rikka-agentjs
```

产出 `packages/page-agent/dist/demo/rikka-agentjs.demo.js`，注入任意页面后右下角出现最小面板。

```html
<script src="/rikka-agentjs.demo.js?model=YOUR_MODEL&baseURL=YOUR_BASE_URL&apiKey=YOUR_KEY"></script>
```

也支持在加载脚本前设置 `window.rikkaAgentjsConfig = { model, baseURL, apiKey }`。

独立演示应用放在 [demos/](./demos)，`sokoban` 把游戏状态抽成 store，Agent 用原生工具直驱，不启用浏览器插件；右侧面板展示模型调用、工具轨迹与思考过程，并可切换思考等级：

`chat` 单页只挂载默认 `ChatPanel`，用来看对话 UI 本身；种子对话与本地 SSE 假传输都在 `src/demo/`，打开即有内容，不需要 API Key

```powershell
npm install
npm run dev -w sokoban
npm run dev -w chat
```

> Derived from [alibaba/page-agent](https://github.com/alibaba/page-agent) (MIT).
> Upstream copyright and license notices are preserved in [LICENSE](./LICENSE).
