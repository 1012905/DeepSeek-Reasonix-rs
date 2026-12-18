# demos

演示应用，每个 demo 自带工具链

| demo      | 说明                                                                    | 启动（在 rikka-agentjs 根目录） |
| --------- | ----------------------------------------------------------------------- | ------------------------------- |
| `sokoban` | React + Vite 推箱子，内置 AI 助手，通过原生工具驱动游戏                 | `npm run dev -w sokoban`        |
| `chat`    | 单页只挂载 `ChatPanel`，用来看默认对话 UI；本地假传输，打开即有种子对话 | `npm run dev -w chat`           |

- `sokoban` 声明了 `@rikka-agentjs/agent`、`@rikka-agentjs/chat-core` 与 `@rikka-agentjs/chat-react` 依赖，已注册进根 `workspaces`，根目录 `npm install` 一次即可
- agent 直接调用 `get_state` / `move` / `undo` / `restart` / `load_level`，不启用浏览器插件
- `chat` 只依赖 `@rikka-agentjs/agent`、`chat-core` 与 `chat-react`，页面没有标题与工具栏；种子对话、演示 Agent 与 SSE 假传输都在 `src/demo/`，改接口地址并填密钥后才发真实请求
- 根 `npm run build` 只构建 `packages/`，demo 构建用 `npm run build -w sokoban` / `npm run build -w chat`
