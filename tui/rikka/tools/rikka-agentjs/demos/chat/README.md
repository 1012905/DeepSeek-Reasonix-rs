# 对话 UI 演示

只挂载 `@rikka-agentjs/chat-react` 的 `ChatPanel`，其余全部保持默认：左侧会话列表与新建、标题栏与右上角清空、消息流、输入区内的模型选择与思考二级菜单、输入框下方的上下文占用与压缩、设置面板与环境面板，页面没有标题、工具栏或其他控件

## 运行

在 rikka-agentjs 根目录执行：

```bash
npm install
npm run dev -w chat
```

浏览器打开终端提示的地址

## 正文渲染

助手正文按 Markdown 渲染（GFM 表格、任务列表、删除线、自动链接与脚注），用户消息、思考块与工具结果保持纯文本

## 持久化

会话与设置写入浏览器 IndexedDB（`rikka-agentjs-chat`），刷新后恢复；首次打开才有种子对话，之后新建会话保持空白

- 在「设置」里改供应商/模型与参数会写入模型目录；密钥只留在内存
- 想恢复首次打开的种子内容，清掉该站点的 IndexedDB 或站点数据后刷新
- IndexedDB 不可用时退回内存，只保留当前页面

## 演示传输

`src/demo/transport.ts` 用本地 SSE 替代网络请求，种子对话在 `src/demo/messages.ts`，打开即有内容，发消息也能看到流式回复、思考折叠与停止按钮，不需要 API Key

- 演示模型地址固定在 `https://demo.rikka.local/v1`，模型名是 `demo-model`，上下文窗口 8192
- 设置面板按供应商 → 模型目录组织，可增删两端并从 `/models` 拉取；演示用内存存储，目录与密钥刷新后即失效
- 在「设置」里改模型名或能力位仍在演示地址内，继续走本地假传输
- 把接口地址换成其他 OpenAI 兼容地址并填密钥后才发真实请求，密钥只留在内存里
- 关闭「流式输出」后演示传输改回普通 JSON 响应

## 文件

| 文件                    | 作用                                                                          |
| ----------------------- | ----------------------------------------------------------------------------- |
| `src/App.tsx`           | 唯一的页面结构，只渲染 `ChatPanel workspace`，默认浅色                        |
| `src/main.tsx`          | 先 `hydrate()` 再挂载，避免首屏自动建空会话                                   |
| `src/demo/session.ts`   | 会话组工厂、演示 Agent、IndexedDB 存储与 `ChatSession` 的设置桥接；仅首个会话带种子 |
| `src/demo/messages.ts`  | 种子对话：Markdown 正文、思考块与工具卡                                        |
| `src/demo/transport.ts` | 本地假传输，按帧推送 SSE                                                      |
| `src/styles.css`        | 页面底板与 760px 居中列，不碰组件内部                                         |
