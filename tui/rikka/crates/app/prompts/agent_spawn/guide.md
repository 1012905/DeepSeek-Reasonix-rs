# agent_spawn 用法

派遣一个子代理。调用者必须是会话；子代理不能再派遣。阻塞返回：派遣管线走完才回结果，期间的多智能体事件与结果一起交付

## 写法

```text
<｜rcip_start｜>
<｜agent_spawn_start｜>
{"prompt": "实现登录页", "title": "登录页", "cwd": "C:\\work\\app"}
<｜agent_spawn_end｜>
<｜rcip_end｜>
```

```text
<｜rcip_start｜>
<｜agent_spawn_start｜>
{"prompt": "接着做", "inherit": {"session": "s-1", "at": "t-3"}}
<｜agent_spawn_end｜>
<｜rcip_end｜>
```

```text
<｜rcip_start｜>
<｜agent_spawn_start｜>
{"prompt": "并行改", "worktree": {"branch": "agent/login", "mode": "new", "base": "main", "repo": "C:\\repo"}}
<｜agent_spawn_end｜>
<｜rcip_end｜>
```

- `prompt` 必填，是子代理首句
- `cwd` / `worktree` / `inherit` 三者互斥；都不给时用调用者 cwd
- `worktree`：`branch` 必填，`mode` 取 `new` 或 `existing`（缺省 `new`），`repo` 缺省调用者 cwd
- `new`：从 `base` 新建分支再建 worktree；`base` 缺省 HEAD，可给本地或远程引用；分支已存在回 `branch_exists`，不碰工作区
- `existing`：分支必须已存在，仍然新建 worktree，不复用任何已有 worktree 路径；`base` 无意义
- `existing` 的分支已被某个 worktree 或主检出占用时，会派生 `<branch>-wt-<n>`：子代理实际不在你给的这条分支上
- 要复用已有 worktree，改用 `cwd` 指向 `agent_catalog` 返回的 worktree 路径，不要用 `existing`
- 实际分支不随结果返回；需要确认时在首句让子代理执行 `git rev-parse --abbrev-ref HEAD` 并报告
- `inherit`：`session` 与 `at` 必填；适配器要声明 `sessions.fork` + `sessions.park`
- `model` / `agent` / `effort` / `permission` 是可选覆盖，必须命中 `[orch]` 白名单
- 返回 `{"spawn":0,"session":"s-2"}`；校验失败直接回错误码，建会话或首句失败回失败码与原因（会话若已建出会保留）
- 派遣成功后自动注册异步监听
