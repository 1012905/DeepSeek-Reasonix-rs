# agent_get 用法

看一个会话的详情：会话行、直接子会话、待处理请求、排队提示词与监听注册

## 写法

```text
<｜rcip_start｜>
<｜agent_get_start｜>
{"session": "s-2"}
<｜agent_get_end｜>
<｜rcip_end｜>
```

- `session` 必填
- 返回 `{"session":{"row":{...},"child_sessions":[...],"pending":[...],"queued":[...],"watches":[...]}}`
- 待处理请求带 id、种类、标题、选项与字段；需要回应时把 `request` 值交给 `agent_respond`
- 看不到的会话返回 `not_visible`，不存在返回 `unknown_session`
