# agent_read 用法

读一条或一段上下文条目的全文，条目 id 来自 `agent_view`

## 写法

```text
<｜rcip_start｜>
<｜agent_read_start｜>
{"session": "s-2", "item": "t-1:3", "bytes": 4096}
<｜agent_read_end｜>
<｜rcip_end｜>
```

```text
<｜rcip_start｜>
<｜agent_read_start｜>
{"session": "s-2", "from": "t-1:0", "to": "t-2:4"}
<｜agent_read_end｜>
<｜rcip_end｜>
```

- `session` 必填；`item` 与 `from`/`to` 二选一，同时出现会被拒绝
- 区间按条目顺序拼接，逐条截断
- `bytes` 缺省 4096，收在 1..=65536
- 结果正文超过 64 KiB 回 `result_too_large`，减小 `bytes` 或缩短 `from`/`to` 区间
- 返回 `{"items":[{"id":...,"kind":...,"text":...,"truncated":...}]}`
- 图片等媒体条目只回引用，不搬像素
- 未知 id 返回 `unknown_item`
