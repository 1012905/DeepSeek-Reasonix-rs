# acp2rsjp

ACP 与 agent-tui 适配器协议的桥：对 ACP agent 是 client，对 agent-tui 是 adapter server。`--serve` 作为适配器运行；其余参数是协议探针。架构见 [docs/architecture.md](docs/architecture.md)

## 构建与测试

```bash
cargo build
cargo test
```

## 作为适配器运行

```bash
acp2rsjp --serve --agent claude-agent-acp --cwd /path/to/project
acp2rsjp --serve --agent gemini -- --experimental-acp
acp2rsjp --serve --profile profiles/opencode.toml
```

`--agent` 之后、`--` 之前的参数归 acp2rsjp；`--` 之后全部透传给 agent。Windows 上 npm 安装的 `.cmd` 包装器按 PATHEXT 解析。stdout 只走协议帧，日志与 agent stderr 走 stderr

会话列表默认问 agent 的 `session/list`：本进程建过的沿用原 id，agent 里能 `load` / `resume` 的陌生会话才登记，其余不列出来。`--session-list local` 只看桥自己的表；`--session-list-cwd false` 不下发 cwd（有 agent 的游标不能与 cwd 同时出现）

握手后会异步建一个临时会话探测 agent 的目录（模型 / agent / 等级），落地页无需等首个会话就能选；有 `session/delete` 能力的 agent 看完就删掉临时会话，没有的由首个同 cwd 且没带 MCP 的 `session.create` 直接接手。`--no-catalog-probe` 或画像 `[catalog] probe = false` 关闭探测，回到目录等首个会话再提取

## 画像

`--profile <path>` 读取 TOML，命令行显式值优先

```toml
[agent]
command = "opencode"
args = ["acp"]

[limits]
max_concurrent_turns = 100
replay_max_events = 20000

[capabilities]
disable = ["status.cost"]

[session]
list = "acp"
restore = "auto"
list_cwd = true
```

字段与语义见 [docs/architecture.md#12-画像](docs/architecture.md#12-画像)；示例见 `profiles/`

## 常用参数

| 参数 | 作用 |
| --- | --- |
| `--create-timeout-ms` | 建会话超时，默认 9000（前端命令预算 10 s） |
| `--cancel-grace-ms` | 取消后等 agent 收尾，默认 5000 |
| `--max-concurrent-turns` | 同时进行的 ACP 提示数，默认 100；0 不设闸门 |
| `--replay-max-events` / `--replay-max-bytes` | 每会话回放上限 |
| `--blob-max-bytes` / `--blob-cache-bytes` | 单张图片与每会话图片缓存上限 |
| `--disable-capability` | 不声明某个能力，可重复 |
| `--session-list` / `--session-restore` / `--session-list-cwd` | 会话列表来源、恢复策略与是否下发 cwd |
| `--no-catalog-probe` | 不建启动探测会话，目录等首个会话再提取 |

其余超时与上限见 `--help`，默认值与预算见 [docs/architecture.md](docs/architecture.md)

## 探针与认证

```bash
# 只握手，打印 agent 能力（含 unstable 字段的原始 JSON）
acp2rsjp --agent gemini --probe -- --experimental-acp

# 登录 / 登出；凭据由 agent 自己保存
acp2rsjp --profile profiles/opencode.toml --auth-method opencode-login --probe
acp2rsjp --profile profiles/opencode.toml --logout

# 建会话并打一轮提示，打印 session/update
acp2rsjp --agent gemini --prompt "hello" -- --experimental-acp
```

serve 不执行交互式认证：遇到 `auth_required` 时，错误消息会带可用方法 id

## 假 agent

`fake-acp-agent` 按 JSONL 脚本回放应答，用于协议测试

```bash
fake-acp-agent tests/fixtures/basic.jsonl
```

步骤类型：`expect`（按方法取步骤，`paramsMatch` / `paramsExact` 校验参数）、`on`（先发通知或反向请求，可 `awaitMethod` 等一个通知）、`hang`、`raw`、`exit`；`emit` 支持通知、反向请求与 `delayMs`

## 文档

- [docs/architecture.md](docs/architecture.md)：分层、线程、主循环、状态机、映射与预算
- [docs/INDEX.md](docs/INDEX.md)：文件索引
- `docs/archived/`：归档文档，不再维护
