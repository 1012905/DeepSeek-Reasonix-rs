# agent_interrupt 用法

打断一个会话的当前回合。阻塞返回：受理回执作为工具结果直接返回；结果由子代理的回合失败事件确认

## 写法

```text
<｜rcip_start｜>
<｜agent_interrupt_start｜>
{"session": "s-2", "keep_queue": false, "with_children": false}
<｜agent_interrupt_end｜>
<｜rcip_end｜>
```

- `session` 必填
- `keep_queue` 为真时保留排队中的后续提示词，需要 `sessions.interrupt_keep_queue`
- `with_children` 为真时先打断全部子代理，再打断目标会话
- 返回 `{"accepted":true,"session":"s-2"}`；需要 `sessions.interrupt`
- 打断成功不单独通知，目标会话的回合失败事件会说明结果
