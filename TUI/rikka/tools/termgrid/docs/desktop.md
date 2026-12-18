# 桌面端

TermGrid 用 Tauri 2 打包成桌面应用：外壳只提供系统 WebView、文件对话框与剪贴板，界面与编辑逻辑仍是同一份 `src/`，`dist/` 由外壳直接加载。浏览器版本保留，作为开发与调试入口

## 运行与构建

```bash
npm run desktop:dev      # 起 vite 再开窗口，改前端热更新
npm run desktop:build    # 产物在 src-tauri/target/release/bundle/nsis/
npm run dev              # 纯浏览器调试
```

首次构建需要 Rust 工具链与 MSVC；运行时依赖系统 WebView2（Win10/11 自带）

## 存档布局

桌面端的项目与配置都是文件，目录为 `%APPDATA%\com.rikka.termgrid`

| 文件 | 内容 |
| --- | --- |
| `project.json` | 当前项目存档：画布、图层、组件与预设库 |
| `prefs.json` | 界面偏好：工具、画笔、视图、栏宽与显隐、导出参数 |
| `ai-settings.json` | AI 模型设置与密钥 |
| `ai-chat-index.json` | AI 会话索引：列表、当前选中与全局设置 |
| `ai-chat-<id>.json` | 单个 AI 会话：消息、标题、未读与累计用量 |
| `ai-files-session-<id>.json` | 该 AI 会话的虚拟文件，文本与预览图同表 |

目录里不认识的文件不会被读取也不会被改写

浏览器端聊天记录走 IndexedDB（库 `rikka-tui-chat`，索引丢失按 `session:<id>` 记录重建），虚拟文件与模型设置仍走 localStorage，键名与桌面文件一一对应；两边数据互不相通，换平台用「保存项目文件 / 打开项目」迁移

## 平台抽象

`src/platform` 收口所有与宿主相关的动作，编辑器代码只认门面

- `storage`：`read` 同步走内存缓存，`write` 排队异步落盘。桌面端启动时 `bootPlatform()` 先把存档读进缓存，因此 store 在模块求值时就能同步取到数据，不用把状态层改成异步
- `saveFiles`：浏览器逐个触发下载；桌面端单文件走保存框，多文件（导出全部画布）选一次目录
- `openJsonFile`：浏览器 `<input type=file>`，桌面端系统打开框
- `writeClipboard`：桌面端走剪贴板插件只写文本，浏览器仍可写自定义 MIME
- `httpFetch`：AI 的 HTTP 走 Rust 侧 `tauri-plugin-http`，不受 WebView CORS；浏览器端仍是原生 fetch
- `onBeforeClose`：点窗口 X 与托盘退出都会先 flush 再放行，桌面端负责接管这两个时机

存档读写、导出写盘、打开时读文本都走 `src-tauri/src/main.rs` 的自命令，不用 fs 插件，路径与权限都留在 Rust 侧：存档名只收扁平文件名，导出路径只能来自系统保存框

## 托盘

关窗按钮不退出应用：Rust 在 `RunEvent::WindowEvent` 里拦下 `CloseRequested`，`prevent_close()` 后 `hide()`，窗口收进托盘，进程继续跑

拦截必须写在 app 级事件回调里。`Builder::on_window_event` 与前端 `onCloseRequested` 都收不到关闭事件（实测只有 `Focused` / `Resized` 这类事件能到），只挂在那里的话点 X 会直接销毁窗口并退出进程

- 托盘左键：显示并聚焦主窗口
- 托盘右键：菜单「显示主窗口」「退出 TermGrid」
- 退出只有一个入口：菜单发 `termgrid://quit` 给前端，前端 flush 完再调 `quit_app` 结束进程；Rust 侧另有 2 秒兜底强退，避免前端卡住时点了没反应

`tauri.conf.json` 里没配 `app.trayIcon`，托盘图标直接用 `default_window_icon()`，与 exe 图标同源

## 单实例

`tauri-plugin-single-instance` 注册在 builder 的最前面——它要在 setup 与窗口创建之前拦下第二个进程，否则会先多出一个托盘图标再被清掉

- 重复启动（双击 exe、任务栏固定项）不会开第二个窗口，第二个进程当场结束
- 回调里唤回已有窗口：show + unminimize + set_focus，被收进托盘或最小化都能拉回前台
- 首个实例还在建窗口时回调就可能到达，唤回前先等 `main` 窗口出现，最多 4 秒

## 落盘时机

- 项目编辑后 500ms、偏好变更后 400ms 由上游节流，平台层再合并 120ms 后串行写入
- 页面 `pagehide` / `beforeunload`、窗口收进托盘、托盘退出前都会 `flush`；AI 会话先 `chat.flush()` 把记录写进平台队列，再 `storage.flush()` 落盘
- 写入失败时状态栏常驻「自动保存失败」，下一次写入成功自动恢复
- AI 会话存档恢复失败时状态栏常驻提示，原存档不覆盖
- 存档解析失败不覆盖原文，界面提供另存原始内容

## 已知边界

- 终端字体仍从 CDN 按需加载，离线时退回本机等宽字体，格宽按实际字体度量重算，不会错位
- AI 的 HTTP 请求由 Rust 侧发出（`tauri-plugin-http`），不受 WebView CORS 约束；`capabilities` 里的 `http` scope 为 http/https 全通配，因为接口地址由用户填写
- 插件会给请求带上 WebView 的 Origin（打包后为 `http://tauri.localhost`），按 Origin 拒绝的服务需要另行处理
- 插件关闭了 cookie jar，TLS 根证书读系统，兼容企业代理
