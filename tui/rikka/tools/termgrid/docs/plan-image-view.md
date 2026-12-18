# 方案：预览出图落文件，模型按需查看

## 背景

现在 `termgrid.canvas.preview({ image: true })` 渲染 PNG 后直接塞进会话的视觉队列，下一次 LLM 请求无条件带上

由此带来的三个问题

- 模型没有选择权：看不看、什么时候看都由 preview 单方面决定，改完大改再看，图已经过期
- 图片不落地：没有名字可引用，`file_ls` 里看不到，也无法在下一轮之前确认产物
- 一轮只有一张：覆盖式单槽，无法做改前改后对照

## 机制约束

code 呈现下工具结果只能是文本；OpenAI 兼容传输层的 `tool` 角色也只收字符串。图片要进模型视野，只有一条物理通道：作为一条额外的 user 消息随**下一次**请求进入

所以本方案不改「注入」这一步，只改触发者：从 preview 隐式排队，变成模型调 `view_image` 显式点名

## 改后链路

```text
run_code 内 termgrid.canvas.preview({ image: true })
  → compositeCanvas → renderCanvasToCanvas → PNG dataURL
  → host.writeImage(name, base64, mime, 尺寸)
  → 返回 { name: "preview-1.png", width, height, scale, bytes }

模型直接调 view_image({ path: "preview-1.png" })     // file_* 已在 wire 上，不必写程序
  → store.readBinary → 拼回 data URL → 排进 pending
  → 下一次 LLM 请求由 buildVisualMessage 作为 image part 带上，取走清空
```

`view_image` 加进 `FILE_TOOL_NAMES`，因此在 code 模式下自动进入 `modelFacingTools`，成为顶层 wire 工具，同时也能以 `tools.view_image` 在程序内调用

## 改动清单

### A. rikka-agentjs/packages/agent：虚拟文件支持二进制

**A1 `files/types.ts`**

- `VirtualFileStorage` 载荷由 `Record<string, string>` 升级为 `Record<string, StoredVirtualFile>`，`StoredVirtualFile = { content: string; mime: string }`
- `VirtualFilesConfig` 增加 `maxBinaryBytes`（单张图片上限），默认与 `maxFileBytes` 相同
- `FILE_TOOL_NAMES` 追加 `view_image`
- 新增 `VirtualFileBinaryRead { name; base64; mime; bytes; width?; height? }`、`VirtualFileBinaryWriteResult`

**A2 `files/store.ts`**

- `Entry` 增加 `mime`，`lines` 只对 `text/*` 有意义，二进制恒 0
- 新增 `writeBinary(name, base64, meta)` 与 `readBinary(name)`
  - 名字仍走 `NAME_PATTERN`；`bytes` 按 base64 折算成原始字节（`len * 3 / 4` 去 padding）
  - 单张走 `maxBinaryBytes`，总量仍计入 `maxTotalBytes`
- 文本侧收口：`read` / `edit` 对二进制抛错并提示 `view_image`；`rename` 保留 mime；`delete` 通用
- `ensureLoaded` 校验新载荷（缺 mime 视为坏数据丢弃，与 termgrid 现有「读坏当空表」一致）

**A3 `files/tools.ts`**

- 新增 `view_image` 工具，入参 `{ path }`
  - 读失败、非图片、模型无视觉，各自返回一条文本说明，不抛错（避免模型反复重试）
  - 成功时调 Agent 注入的 attach 回调，返回 `Attached "preview-1.png" (1080×540) for the next request`
- `file_ls` 每条带 mime 与字节数
- `file_read`、`file_edit`、`file_check_js`、`run` 对二进制报错并指向 `view_image`
- `file_grep`、`readAll` 跳过二进制，避免 base64 被当文本行扫
- `file_write` 已存在二进制时拒绝，要求先 `file_delete`

**A4 `Agent.ts`**

- 内部 `pendingVisuals: VisualContextImage[]`，`attachVisual(image, label)` 先判 `capabilities.vision`
- `collectVisualContexts` 在配置的 sources 之后合并 pending，每张记一条 `VisualContextInfo`（label 用文件名），取走清空；单次请求上限 4 张，超出丢最旧
- `turnend` 与 `dispose` 清空
- 公开 `get fileStore(): VirtualFileStore | null`，供宿主写入图片

**A5 `prompt/virtual-files.md`**

补一段图片文件规则：图片也一样扁平存放、`file_ls` 可见、`file_read` 不可读、`view_image` 是唯一读取方式、图片在**下一次**请求才可见

### B. termgrid

**B1 `api/core.ts`**

- `DesignHost` 删除 `queueVisualContext`，改为 `writeImage(input): Promise<{ name; bytes }>`，入参含 canvasId、base64、mime、宽高、scale
- `PreviewImage` 换成 `PreviewImageFile { name; base64; mime; width; height; scale }`，只作为宿主入参，不返回 code 程序

**B2 `api/types.ts`**

- `PreviewImageMeta` 改为 `{ name; width; height; scale; bytes }`，删掉 `id`、`mimeType`、`toModel`
- `LIMITS` 增加 `previewImageBytes: 2 * 1024 * 1024`

**B3 `api/methods/preview.ts`**

- `canvas.preview` 变为异步：渲染后调 `host.writeImage`，把名字写回结果
- 命名交给宿主，preview 只消费返回值；仍保留 `scale` / `transparent` / `scanlines` 与像素上限校验

**B4 `api/define.ts`、`api/index.ts`**

- `defineMethod` 的 execute 允许返回 Promise（`invokeDesignMethod` 原样透传，`code-api` 的 async execute 自动 await）
- `createDesignApi.preview` 改为返回 Promise，其余方法保持同步

**B5 `api/store-host.ts`**

- `StoreDesignHostOptions` 用 `writeImage` 取代 `queueVisualContext`

**B6 `ai/agent.ts`**

- 删除 `pendingVisual`、`sessionHost.queueVisualContext`、`turnend` 清图与整个 `visualContexts` 配置
- 改为向宿主注入 `writeImage`：读 `agent.fileStore`，按已有 `preview-N.png` 求下一个序号，写二进制
- `files` 限额按 B7 传

**B7 `ai/files.ts`**

- storage 载荷升级为 `{ content, mime }`，`sanitize` 同时校验 mime
- 限额拆分：文本单文件 32 KiB、图片单张 2 MiB、总量 4 MiB、文件数 40

**B8 `ai/prompts/system.md`**

「预览与图片」一节重写：preview 出图返回文件名；看观感要 `view_image`；图片下一次请求才可见；无视觉时明确告知降级为纯文本；一轮可看多张但每张都算上下文成本

**B9 测试**

- `tests/designHost.ts`：`visualQueue` 换成 `images` 记录表，实现 `writeImage`
- `tests/api.image.test.ts`：断言改为「生成文件、返回名字、不含 base64」
- `tests/ai.test.ts`：脚本改成 preview 出图 + `view_image`，断言第二次请求末尾出现 image part、`snapshot.messages` 无 base64
- `api.code.test.ts`：preview 异步后的调用与断言
- SDK 侧补 `store` 二进制往返、`view_image` 注入与无视觉分支、grep 跳过二进制

## 已定决策

| 项 | 取值 |
|---|---|
| 图片落地 | 虚拟文件库，存裸 base64 + 独立 mime |
| 命名 | 自动 `preview-N.png`，会话内递增，不清理 |
| 查看触发 | 模型显式调 `view_image`，注入仍是下一条 user 消息 |
| 单次请求张数 | 4，超出丢最旧（`MAX_PENDING_VISUALS`） |
| 无视觉模型 | `view_image` 返回说明文本，不入队、不报错 |

## 风险与对策

- **localStorage 配额**：图片总量压到 4 MiB，超限报 `[limit-exceeded]` 并提示降 scale 或 `file_delete` 旧图；项目存档与虚拟文件是两个 key，不会互相挤爆
- **写盘放大**：每次写文件都序列化整表，图片多时单次写可达数 MiB。先观察，必要时给 persist 加节流（不在本期）
- **base64 污染检索**：`file_grep`、`readAll` 必须跳过二进制，否则内存与输出都会被撑爆
- **覆盖图片**：`file_write` 遇二进制直接拒绝，「先删再写」是唯一路径，避免 mime 与内容错配
- **撤销边界**：preview 只写文件不改文档，不进撤销栈，也不需要 `begin/commit`

## 验收

- preview 之后 `file_ls` 出现 `preview-1.png`，类型 `image/png`，字节数正确
- `file_read preview-1.png` 报错并指向 `view_image`
- `view_image` 成功后第二次请求的 messages 末尾出现 image part，`snapshot.messages` 不含 base64
- 无 vision 模型调 `view_image` 得到说明文本，且不产生图片消息
- 同一轮连续看两张，下一次请求带两张，第 5 张挤掉最早一张
- `file_write` 覆盖已有图片被拒

## 不做

- SDK 让 tool 结果原生带 image part：需要按供应商分支，OpenAI Chat Completions 仍要降级成下一条 user 消息
- AI 栏展示模型看到的缩略图
- 图片自动淘汰或过期清理
