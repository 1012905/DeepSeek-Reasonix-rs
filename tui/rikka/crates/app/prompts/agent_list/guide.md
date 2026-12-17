# agent_list 用法

列出调用者能看到的会话，按更新时间倒序；缺省只含自己与直接派遣的子代理

## 写法

```text
<｜rcip_start｜>
<｜agent_list_start｜>
{"scope": "children"}
<｜agent_list_end｜>
<｜rcip_end｜>
```

- `scope` 可选 `children` / `frontend` / `all`，缺省 `children`
- `children` 是自己加直接子代理；`frontend` 与 `all` 也受可见范围过滤
- 返回 `{"sessions":[...],"total":N,"truncated":true|false}`，最多 50 行，多出的看 `total`
- 结果正文超过 64 KiB 回 `result_too_large`，缩小 `scope`
- 每行带会话 id、标题、cwd、状态、最近终态、模型、agent、权限、父会话、子会话数、排队数、监听数与更新时间
- 要判断子代理做到哪一步，用 `agent_get` 看排队与待处理请求，用 `agent_view` 看上下文树
