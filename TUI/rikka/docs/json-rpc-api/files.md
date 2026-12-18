# 文件与 Blob

本页定义 `@` 文件补全与 blob 分块传输：图片下行（`blob.get`）与附件上行（`blob.put`）。能力门见 [capabilities.md](./capabilities.md#3-门控)

## 1. 文件补全

### `CompletionItem`

`{value, label, kind, detail?}`；`kind` 为 `file` / `directory`

### `files.complete`

能力：`files.complete` ｜ 应答：`{items: CompletionItem[]}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `query` | `string` | 是 | `@` 之后的部分；空时返回工作目录顶层 |
| `limit` | `u32` | 否 | 候选数量上限 |

**应答**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `items` | `CompletionItem[]` | 是 | 返回顺序即候选顺序 |

**拒绝** `limit` 为 0 → `-32602`

## 2. `BlobRef`

同一对象两个方向共用：下行由适配器声明（`image` 块里的字节），上行由前端声明（`blob.put` 推给适配器的附件）。字段与校验规则完全相同：

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | `string` | 是 | 会话内唯一，同一 id 对应同一份字节；上行由前端分配（`up-` 前缀加 sha256 前 16 位） |
| `mime` | `string` | 是 | MIME 类型 |
| `size` | `u64` | 是 | 总字节数 |
| `sha256` | `string` | 是 | 整份字节的小写十六进制 SHA-256 |
| `name` | `string` | 否 | 展示名，缺省用 `id` |

## 3. 下行 `blob.get`

能力：`chat.images` 或 `prompt.attachments` 任一可用 ｜ 应答：`{bytes_b64, next_offset?}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `blob` | `string` | 是 | blob id |
| `offset` | `u64` | 是 | 本块起点，首块为 0 |
| `max_bytes` | `u32` | 是 | 本块最大字节数；前端每次 256 KiB |

**应答**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `bytes_b64` | `string` | 是 | 本块字节的 base64 |
| `next_offset` | `u64` | 否 | 下一块起点；缺省表示已到末尾 |

**规则**

- 前端从 `offset = 0` 开始，每次请求 256 KiB，按 `next_offset` 继续，直到缺省
- 适配器不得返回超过 `max_bytes` 的字节；`next_offset` 非 `null` 时必须严格前进且等于 `offset + len(bytes)`
- 总长度必须等于 `size`，整份 SHA-256 必须等于 `sha256`；任一不符都不展示
- 单对象超过适配器声明的 `max_blob_bytes` 时前端直接拒绝，不发 `blob.get`
- blob 只在会话存活期内保证可读；会话删除后前端丢弃缓存与在途拉取
- 适配器发 `BlobRef` 前必须已经能读回字节；来源失效就改发 `file_ref`，不要悬空引用

## 4. 上行 `blob.put`

能力：`prompt.attachments` ｜ 应答：`{next_offset?}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 会话 |
| `blob` | `string` | 是 | blob id，由前端分配，会话内唯一 |
| `mime` | `string` | 是 | MIME 类型 |
| `size` | `u64` | 是 | 整份字节的总长，首块即声明 |
| `sha256` | `string` | 是 | 整份字节的 sha256，首块即声明 |
| `name` | `string` | 否 | 展示名 |
| `offset` | `u64` | 是 | 本块在整份字节里的起点；首块为 0，之后必须等于上一块的 `next_offset` |
| `bytes_b64` | `string` | 是 | 本块字节的 base64，每块 256 KiB |

**应答**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `next_offset` | `u64` | 否 | 整份已收齐并核对通过时为 `null`，否则是下一块的起点 |

**规则**

- 前端先算出整份 `size` 与 `sha256`，首块即声明；`offset = 0` 起每块 256 KiB，`next_offset` 非 `null` 时必须等于 `offset + len(bytes)`
- 末块到齐后适配器核总长与 SHA-256，通过则应答 `next_offset: null`；不符或块序断裂整份丢弃并回 `-32000`，前端重传一次
- `size` 超过适配器 `max_blob_bytes` 时按 `-32000` 拒收，前端据此不发
- 未收齐的分块在会话删除、进程退出、10 分钟无新块后丢弃
- `prompt.attachments` 里的每个引用都必须是已收齐的上行 blob；收不回来的引用让整条 `prompt` 以 `-32000` 拒收，不做「先收下再补字节」
