# 方案：AI 会话历史落本机存档

状态：已实现（浏览器端走 IndexedDB，图片原样保存，旧虚拟文件槽不做兼容，历史不设上限）

## 目标

- 会话消息、标题、重命名、未读、累计用量与当前选中跨刷新、重启保留
- 左轨会话列表按上次顺序恢复，空会话与最后一个会话的禁删规则不变
- 虚拟文件与会话一一对应，不再按创建顺序分配槽位
- termgrid 的 README、需求文档与代码注释统一描述为会话历史落本机存档
- 存档边界明确收口：草稿、密钥、trace 不进聊天记录

## 设计

选 chat-core 的 `ChatStorage`：桌面端按会话写平台文件，浏览器端写 IndexedDB；单会话单文件，避免每轮重写全量历史

### 存档布局

桌面端文件

| 文件 | 内容 |
|---|---|
| `ai-chat-index.json` | `ChatWorkspaceIndex`：版本、activeId、全局设置、会话 id 列表 |
| `ai-chat-<id>.json` | `ChatSessionRecord`：消息、用量、标题、重命名、时间、未读 |
| `ai-files-session-<id>.json` | 该会话的虚拟文件，文本与预览图同表 |

逻辑 key

```text
rikka-tui:ai:chat:index          -> ai-chat-index.json
rikka-tui:ai:chat:<id>           -> ai-chat-<id>.json
rikka-tui:ai:files:session:<id>  -> ai-files-session-<id>.json
```

浏览器端

- 聊天记录走 IndexedDB：库 `rikka-tui-chat`，仓库 `records`，键 `index` 与 `session:<id>`
- 虚拟文件、模型设置继续走现有平台 storage（localStorage）
- 不用 localStorage 存聊天记录，避免图片与多会话挤爆 5 MB

`<id>` 是 `ChatWorkspaceStore` 生成的 `ws_*`，统一按 `[A-Za-z0-9_-]{1,64}` 校验；桌面文件名仍在 `store_path` 的扁平名规则内

### 启动与恢复

1. `bootPlatform()` 先完成平台存档 hydrate
2. `initTermgridAi()` 创建带 `storage` 的 workspace，`await workspace.hydrate()`
3. hydrate 内没有记录会自动补一个空会话，之后不再额外 `workspace.create()`
4. `main.tsx` 在渲染 App 前完成 AI 初始化；`AiPanel` 拿到的已是可用的单例
5. `ChatPanel` 保持现有「activeId 为空时补会话」的兜底，但因初始化已保证 activeId，不会与 hydrate 抢跑
6. hydrate 失败时按错误类型处理：版本不兼容不迁移、不覆盖原文件，提示后由用户确认重建；单条记录损坏由 chat-core 跳过；索引损坏尝试按会话文件重建，仍失败则提示并保留原存档

恢复单会话时，宿主建 Agent 后调用 `replaceMessages(messages, { usage })`，同时还原消息与累计用量；标题、未读、时间、当前选中由 `ChatWorkspaceStore` 自己还原

### 保存时机

- 一轮结束且 idle 后 500ms 去抖保存单会话记录
- 新建 / 改名 / 切换选中 / 未读 / 设置变化时保存索引
- 窗口关闭、收进托盘、托盘退出前：编辑器 `save()` + `flushPrefs()` → `await chat.flush()` → `await storage.flush()`
- `pagehide` / `beforeunload` 仍做一次不等待的 `chat.flush()`，桌面端以 `onBeforeClose` 为准
- 退出时不要调用 `workspace.dispose()`：它会把所有会话连同虚拟文件清掉

### 新建、关闭与清空

- 新建会话：`ChatWorkspaceStore` 生成 id 后传给工厂，工厂用 id 建文件 key；空会话照现有规则清理
- 关闭会话：子类化 `ChatWorkspaceStore.close(id)`，`super.close()` 删聊天记录，再由宿主删该会话的虚拟文件
- 清空对话：`ChatSession.reset()` 已清消息、用量与虚拟文件，autosave 写回空记录
- 会话的 `dispose()` 不再清虚拟文件，只释放 session / agent；删除清理只挂在显式 `close()` 上

### 虚拟文件绑定

- `ChatWorkspaceCreateInput` 增加 `id`，`createEntry()` 在调用工厂时带上
- 工厂按 `rikka-tui:ai:files:session:<id>` 建存储，恢复会话与新建会话走同一套 key
- 删除 `clearSecondaryFileSlots()`；启动时不再按槽位清文件
- 旧 `rikka-tui:ai:files` 与 `rikka-tui:ai:files:<n>` 不再读取、不迁移、不自动清理：旧槽文件留在原处，新代码不接管
- 桌面适配与 IndexedDB 适配在 `readIndex` 时补扫会话记录，索引缺失或漏项都补进 `sessionIds`；不自动删聊天记录，也不清理旧虚拟文件

## 改动清单

### A. rikka-agentjs/packages/chat-core

- `workspace.ts`：`ChatWorkspaceCreateInput` 增加 `id`，`createEntry()` 传入
- `workspace.persistence.test.ts` 等：更新工厂入参断言，补「恢复时 usage 一并还原」用例
- `README.md` / `docs/requirements.md` 中关于 ChatStorage 可选的表述保持与 SDK 行为一致，不描述 termgrid 端

### B. termgrid

- 新增 `src/editor/ai/chat-storage.ts`：`createChatStorage()` 按平台返回桌面平台适配或 IndexedDB 适配；读写索引 / 记录，写失败转 `ChatStorageError`，提供会话 id 校验与索引缺失重建
- `src/editor/ai/agent.ts`
  - `ChatWorkspaceStore` 传 `storage`、`autosave`、`onStorageError`
  - 删掉启动时的 `clearSecondaryFileSlots()` 与 `workspace.create()`
  - 工厂接收 `input.id`，按 id 建虚拟文件 key
  - 恢复消息走 `replaceMessages([...messages], { usage })`
  - 子类化 workspace 的 `close()` 做虚拟文件清理
  - 暴露 `flush()` 供 App 关窗调用
- `src/editor/ai/files.ts`
  - key 改为 `rikka-tui:ai:files:session:<id>`
  - 删除 `clearSecondaryFileSlots`；旧槽不读取、不迁移、不清理
- `src/editor/ai/instance.ts`
  - 新增 `initTermgridAi()`：建单例并 `await hydrate()`
  - `termgridAi()` 只返回已初始化单例
- `src/main.tsx`
  - `bootPlatform()` 后、渲染前完成 AI 初始化；可与字体加载并行
- `src/editor/App.tsx`
  - 关窗 handler 增加 `await ai.flush()`
- `src/platform/desktop.ts`
  - `FILES` 增加 `ai-chat-index.json`
  - `fileOf` / `keyOf` 增加聊天会话与按 id 虚拟文件的映射与正则
  - 移除旧 `ai-files.json` / `ai-files-N.json` 的槽位映射
- `src/editor/store`、`StatusBar`
  - AI 存档失败经 `onStorageError` 提示状态栏，与项目自动保存失败分开
- 测试
  - `tests/chat-storage.test.ts`：索引 / 记录往返、索引缺失与坏索引重建、非法 id、坏会话、删除、写入失败
  - `tests/files.test.ts`：按会话 id 隔离、坏条目清洗、写失败不抛错
  - `tests/ai.test.ts` 补恢复后继续对话、工具配对不断尾（后续接入真实 worker 时）

## 文档改动

- `README.md` AI 设计段落写明「会话历史与虚拟文件都保存在本机存档，模型设置与密钥同处」
- `README.md` 主要能力补了 AI 会话历史自动保存与恢复
- `docs/desktop.md` 文件表列出 `ai-chat-index.json`、`ai-chat-<id>.json`、`ai-files-session-<id>.json`；浏览器端标注 IndexedDB 例外
- `docs/INDEX.md` 文件树与模块说明已同步
- `docs/requirements.md` §10 补了 AI 会话持久化与关闭清理
- `src/editor/ai/agent.ts` 注释按会话 id 绑定虚拟文件

收尾检查

```text
rg "会话历史" tools/termgrid
```

只允许命中本方案文档；命中其他文档或注释时按目标描述改写

## 风险与对策

- **图片附件体积**：单张默认上限 8 MB，多轮多图会让单会话记录暴涨。已定原样保存、不压缩、不设上限；体积压力靠平台写入失败提示与后续清理兜底
- **启动变慢**：hydrate 会恢复全部会话并各建一个 Agent。先按现状实现并测量；会话多到明显拖启动时再做按需恢复（本期不做）
- **写放大**：每轮 idle 写整个会话 JSON。按会话分文件已把影响限制在单会话；图片多时仍可能到几十 MB
- **桌面写入失败**：平台写是排队异步，`storage.write` 返回 true 不代表已落盘。沿用现有自动保存失败提示与脏队列重试；聊天记录只做尽力而为的落盘一致性
- **索引与记录不同步**：崩溃可能留下无索引的会话记录。桌面适配按会话文件补齐，浏览器 IndexedDB 适配按 `session:*` 键补齐；恢复顺序按 `updatedAt`
- **损坏与版本**：版本不兼容不做迁移、不覆盖原文件，提示后由用户确认重建；单会话格式错误跳过并提示，索引错误先尝试重建
- **密钥泄漏**：`ChatSessionRecord` 不含 apiKey，`ChatWorkspaceIndex.settings` 也不含；验收时 grep 存档确认无 `sk-`
- **多标签页**：桌面单实例；浏览器多标签同时写 IndexedDB 为后写覆盖，不额外做锁
- **隐私**：聊天记录是明文 JSON / IndexedDB，与项目文件同机存放，不做加密
- **误删虚拟文件**：删除钩子只挂显式 `close()`；`dispose()` 与恢复回滚不得清文件

## 验收

- 发两轮、改名、再建第二个会话并切换选中，重启后列表、顺序、标题、未读、当前选中、消息、用量都恢复
- 重启后继续在同一会话发消息，工具调用与工具结果配对完整，不出现断尾
- 关闭会话后 `ai-chat-<id>.json` 与 `ai-files-session-<id>.json` 删除，其他会话不受影响
- 清空对话后消息、用量与虚拟文件清空，记录仍保留为空会话
- 浏览器刷新后聊天记录与消息恢复；桌面端文件落在 `%APPDATA%\com.rikka.termgrid`
- `ai-chat-*.json` 里没有 apiKey，也没有预览图 base64；预览图仍在 `ai-files-session-<id>.json`
- 索引缺失 / 单条记录损坏 / 版本不匹配三种启动场景都有明确结果，不丢其他正常会话
- 仓库内 termgrid 文档与注释统一描述为会话历史已保存

## 不做

- 不做旧版本聊天记录迁移；版本不兼容只提示并保留原文件，重建由用户确认
- 未发送草稿、trace、API Key 不进聊天记录
- 不做每会话独立模型设置；沿用 chat-core 的全局设置
- 不做跨设备同步、云备份、聊天记录导出、全文搜索
- 不把 Agent 压缩前的完整原始历史额外归档；存的就是当前会话可见的消息
- 不在本期做按需懒恢复与归档淘汰
- 不做旧虚拟文件迁移；旧 `ai-files.json` / `ai-files-N.json` 不读取、不清理

## 已定

- 浏览器端完整持久化，聊天记录走 IndexedDB
- 用户上传图片原样保存，入会话前不压缩
- 不做旧虚拟文件兼容：旧槽不读取、不迁移、不清理
- 总量与单会话上限均不设
