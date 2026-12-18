# 推箱子

用 React + TypeScript 写的 5 关小游戏，界面保持简单。

## 运行

在 rikka-agentjs 根目录执行：

```bash
npm install
npm run dev -w sokoban
```

浏览器打开 http://localhost:5173

## AI 助手

右侧面板来自 `@rikka-agentjs/chat-react` 的 `ChatPanel` 与 `@rikka-agentjs/chat-core` 的 `ChatSession`
首次使用在「设置」里填 OpenAI 兼容接口的 baseURL、model、apiKey，配置存在 localStorage
接口要允许浏览器跨域请求
agent 通过原生工具直接读写游戏状态，不启用浏览器插件
面板会显示思考过程、工具调用与结果，工具结果可以展开
思考等级在头部切换；「关闭」会显式传 none，只有模型支持时才能关
单轮最多 160 步，到上限后再发「继续」可以接着走

## 操作

- 方向键 / WASD 移动
- Ctrl+Z 或点「撤销」退一步
- R 或点「重来」重置本关

## 单文件版

```bash
npm run pack
```

会在根目录生成 `推箱子.html`，可直接双击用浏览器打开，不需要启动服务器。

## 关卡

5 关全部经求解器验证可解：

| 关卡 | 名称 | 箱子 |
| --- | --- | --- |
| 1 | 起步 | 1 |
| 2 | 并肩 | 2 |
| 3 | 三连 | 3 |
| 4 | 绕行 | 3 |
| 5 | 四面 | 4 |

第 4 关的箱子要按从下往上的顺序推，否则会被堵住。
