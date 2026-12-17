# 真实 agent 矩阵

测量方式：`acp2rsjp --profile profiles/<agent>.toml --probe`，只做握手与 `session/new`，不发提示，不消耗模型额度

测量环境：Windows，2026-11-30；doubao 于 2026-12-11 用 2.40.2 复测

| agent | 版本 | 认证 | 会话能力 | 提示能力 | 目录 | 降级项 |
| --- | --- | --- | --- | --- | --- | --- |
| OpenCode | 2.2.5 | `opencode-login`（agent 侧） | load、list、delete、additionalDirectories、resume、close、fork（unstable） | image、embeddedContext；mcp http | config：model、effort、mode | 没有 `title`：改名只改本地；`fork` 仍在 unstable，桥不声明 |
| doubao | 2.40.2 | 无 | load、list | 无 | modes：default、plan、bypass_permissions；config：model、effort | 没有 close/delete：`session.interrupt` 发 `session/cancel`、`session.delete` 只做本地；没有 `title`；不输出图片；`session/list` 的游标不能与 `cwd` 同时出现，画像关掉 `list_cwd` |
| fake-acp-agent | 测试用 | 可脚本化 | 由 fixture 决定 | 由 fixture 决定 | 由 fixture 决定 | 无 |

两个样本都声明 `loadSession`，历史回放已在 `session/load` 上接好，但回放形状（`messageId`、tool_call 与 update 的顺序）没在真机核过，P5 补测

两个真实 agent 都没有报告 `sessionCapabilities.title`，所以 `session.rename` 在两个样本上都只改本地；桥的同步路径由假 agent 的 `serve-s4-title.jsonl` 覆盖

两个样本都声明了 `loadSession`，按 `load` 优先于 `resume` 的分派，P2 的 resume 路径在真机上还没被触发；只有 `resume` 的 agent 才走它

会话列表默认真调 `session/list`：两个样本都声明了 `sessionCapabilities.list`。未声明的 agent 不会拿到 `sessions.list` 能力位；要退回桥自己的会话表用 `--session-list local`

doubao 的 `session/list` 有一处坑：请求里同时带 `cwd` 和游标就一律回 `-32603 Internal error`（`data.details` 是 `Invalid pagination cursor. Start from the first page after changing scope.`），第二页起全拿不到；它的首屏也不按 `cwd` 过滤，返回的是全设备会话。`profiles/doubao.toml` 因此设 `[session] list_cwd = false`，翻页请求只剩 `cursor` 就能翻完

## 复现

```bash
cargo build
./target/debug/acp2rsjp --profile profiles/opencode.toml --probe
./target/debug/acp2rsjp --profile profiles/doubao.toml --probe
```

需要认证的 agent 先跑一次探针并指定方法：

```bash
./target/debug/acp2rsjp --profile profiles/opencode.toml \
  --auth-method opencode-login --probe
```

登录凭据由 agent 自己保存；serve 阶段不会再阻塞在交互式认证上

## 未测

- Claude Code、Codex、Gemini、Goose 本机未安装；安装后用同样命令补测。它们常见的差异是终端型认证方法、没有 `session/list`、标题与配置项命名不标准
- 提示回合没有在真实 agent 上跑，避免消耗账号额度；文本、工具、权限与图片的映射由假 agent 的 conformance 覆盖。两个 agent 都通过真实 `shell-repl` 建出会话（`tests/fixtures/shell-ops-create.jsonl`），能力升级到 25 项（models/agents/effort）
- 同一连接并发 prompt：默认闸门为 1，不依赖 agent 的并发能力
