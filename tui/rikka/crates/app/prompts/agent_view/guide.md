# agent_view 用法

看一个会话的上下文树：回合 → 条目预览。条目全文用 `agent_read` 取

## 写法

```text
<｜rcip_start｜>
<｜agent_view_start｜>
{"session": "s-2", "offset": 0, "limit": 20, "bytes": 4096, "kinds": ["text", "tool_call"]}
<｜agent_view_end｜>
<｜rcip_end｜>
```

- `session` 必填
- `offset` 从最新回合往回数，缺省 0；`limit` 收在 1..=200，缺省 20
- `bytes` 是每条预览的字节上限，收在 1..=65536，缺省 4096
- 结果正文超过 64 KiB 回 `result_too_large`，减小 `limit` 或 `bytes`
- `kinds` 缺省全要；可选 `user` / `text` / `thinking` / `tool_call` / `tool_result` / `diff` / `image` / `file_ref` / `file_content` / `notice` / `request` / `compaction` / `context` / `host_call`
- 返回 `{"session":...,"complete":...,"gaps":...,"loading":...,"turns":[...]}`；每个条目带 id 与预览
- `complete` 为假表示投影不全；`loading` 为真表示宿主已在后台补历史，稍后重试
- 适配器没有 `sessions.replay` 时只能看到本进程已有的投影，读不到子代理正文
