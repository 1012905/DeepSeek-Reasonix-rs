# agent_watch 用法

监听会话、子代理或可见范围的关键事件。命中后宿主会把事件注入到这里

## 写法

```text
<｜rcip_start｜>
<｜agent_watch_start｜>
{"target": "children", "events": ["turn_completed", "turn_failed"], "mode": "async", "count": 3}
<｜agent_watch_end｜>
<｜rcip_end｜>
```

- `target` 可选 `children`（缺省，自己加直接子代理）、`visible`（当前可见范围）或具体会话 id；不能是调用者自己
- `events` 可选 `turn_completed` / `turn_failed` / `request_pending` / `request_resolved` / `session_removed`；缺省全部
- `mode` 可选 `async`（缺省，每次命中都通知）或 `blocking`（命中一次即注销）
- `count` 是命中次数上限；`count = 0` 等价注销同目标的注册
- 返回 `{"watch":3}`；注销时返回 `{"unwatched":true}`
- 派遣子代理会自动挂常驻监听，不需要再为它注册
- 监听不占调度，只是把事件作为上下文注入；不想被打扰就 `agent_unwatch`
