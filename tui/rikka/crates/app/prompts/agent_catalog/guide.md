# agent_catalog 用法

取模型、agent、权限档位与分支目录。派遣前用它确认可选资源

## 写法

```text
<｜rcip_start｜>
<｜agent_catalog_start｜>
{"session": "s-2", "repo": "C:\\repo"}
<｜agent_catalog_end｜>
<｜rcip_end｜>
```

- 环境未变更的时候，请不要多次调用
- 都可不填；`session` 用来取该会话的权限档位，`repo` 缺省取调用者 cwd
- `repo` 显式给 `null` 表示不带分支目录：调用者 cwd 不是仓库时用它，仍能拿到模型、agent 与权限
- 返回 `{"models":[...],"agents":[...],"permissions":[...],"branches":{...}|null}`
- `branches` 含当前分支、本地与远程引用、worktree 列表
- 分支目录还没读完返回 `branches_loading`，稍后重试；不是仓库返回 `not_repo`
- `models` / `agents` 需要适配器声明对应能力，没声明就是空表，不要据此判断资源不存在
