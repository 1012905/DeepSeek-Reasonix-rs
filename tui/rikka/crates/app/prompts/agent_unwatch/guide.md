# agent_unwatch 用法

注销自己的一个监听。只能注销自己注册的 id

## 写法

```text
<｜rcip_start｜>
<｜agent_unwatch_start｜>
{"watch": 3}
<｜agent_unwatch_end｜>
<｜rcip_end｜>
```

- `watch` 必填，来自 `agent_watch` 的返回值
- 返回 `{"unwatched":true}`；id 不属于调用者时回 `unknown_watch`
- 想按目标一次性注销，用 `agent_watch` 带 `count: 0`
