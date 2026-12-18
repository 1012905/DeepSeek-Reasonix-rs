# agent_respond 用法

回应或放弃一个会话的待处理请求。阻塞返回：受理回执作为工具结果直接返回。请求 id、种类与选项从 `agent_get` 的 `pending` 里取

## 写法

```text
<｜rcip_start｜>
<｜agent_respond_start｜>
{"session": "s-2", "request": "r-1", "answer": "allow"}
<｜agent_respond_end｜>
<｜rcip_end｜>
```

```text
<｜rcip_start｜>
<｜agent_respond_start｜>
{"session": "s-2", "request": "r-1", "dismiss": true}
<｜agent_respond_end｜>
<｜rcip_end｜>
```

- `session` 与 `request` 必填；`answer` 与 `dismiss: true` 二选一
- `answer` 的形状沿用 `ui.response`：审批与计划评审是选项 id；提问是字符串；表单是字段对象；选择是 id 或 id 数组
- 审批与计划评审受 `[orch] respond_approvals`，提问与表备受 `respond_questions`；开关关闭时回 `approval_denied` / `question_denied`
- 返回 `{"accepted":true,"session":"s-2"}`；同步失败直接回错误码，异步失败以 `effect_failed` 通知
- 拿不准值形状时先 `agent_get` 看选项与字段
