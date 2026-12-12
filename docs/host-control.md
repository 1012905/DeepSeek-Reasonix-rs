---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-11
---

# Reasonix host 控制契约（v1）

状态：v1 目标契约，2026-12-11；host 与适配器尚未实现控制面
副本：`agent-tui/adapters/reasonix-adapter/docs/host-control.md` 与 `DeepSeek-Reasonix-rs/docs/host-control.md`，正文逐字相同；文件头按各仓文档规范
范围：发现、控制通道、租约、per-client token、TUI/GUI 共存

## 1 一句话

host 是 per-home 单实例服务，不是某个前端的私有子进程
适配器先读门牌，再连本地控制口，拿一张短期门禁卡，然后走现有 HTTP/SSE
GUI 和 TUI 谁先启动都行，退出时只交租约，不杀 host

## 1.1 不变量

1. 一个 home 一个 host；第二个 host 不碰会话库就退出
2. host 是会话库唯一写者；客户端不直接开会话文件
3. 控制面用 OS 对端身份认证，不靠共享 secret；门牌不放 token
4. 每个客户端 token 独立、带 scope、短期；bootstrap token 只给 spawn 的 Studio shell
5. GUI 和 TUI 对称：谁先起都行，另一个 attach
6. host 生命周期由租约决定，父进程 stdin 只是其中一张租约
7. 控制消息 UTF-8 NDJSON，一行一个对象，上限 64 KiB
8. 所有改状态的 data-plane 请求都要带对应 scope 的 token
9. token 不进 argv、URL query、日志、崩溃包、门牌

## 2 路径

- home：`--host-home` > `REASONIX_RS_HOME` > Windows `%APPDATA%\reasonix-rs` / Unix `~/.reasonix-rs`
- 旧名 `REASONIX_HOME` 不再读取；内核 `roots.rs` 有测试明确拒绝它
- 发现文件：`<home>/runtime/host.json`；目录 0700，文件 0600，Windows 用当前用户 DACL
- 控制端点：以发现文件里的 `socket` 为准，不要自己拼（`<hash>` = sha256(canonical home) 前 16 位 hex）
  - Linux：`$XDG_RUNTIME_DIR/reasonix-rs/<hash>/host.sock`，回退 `$TMPDIR/reasonix-rs-<uid>/<hash>/host.sock`
  - macOS：`$TMPDIR/reasonix-rs-<uid>/<hash>/host.sock`，回退 `/tmp/reasonix-rs-<uid>/<hash>/host.sock`
  - Windows：`\\.\pipe\reasonix-rs-<hash>`
- home 锁：`<locks_dir>/host-<sha256(canonical home) 前 16 位 hex>.lock`，只有 host 拿；适配器不碰
- 当前 `host.rs` 还在给子进程设 `REASONIX_HOME`，对 Rust host 是无效的，必须改成 `REASONIX_RS_HOME`
- 同用户进程在信任边界内；控制通道挡别的用户和远程，不挡同用户恶意进程

## 3 发现记录

字段全部必填，不含任何 secret

| 字段 | 类型 | 含义 |
| --- | --- | --- |
| `v` | int | 记录 schema 版本，当前 1 |
| `protocol` | int | 控制协议版本，当前 1 |
| `host_version` | string | host 产品版本 |
| `instance_id` | string | 这份 home 的稳定身份，跨 restart 不变 |
| `boot_id` | string | 本次 host 进程的随机身份，每次 start 都变 |
| `pid` | int | host 进程号 |
| `started_at_ms` | int | Unix epoch 毫秒 |
| `home` | string | 规范化的绝对 home |
| `transport` | string | `unix` 或 `pipe` |
| `socket` | string | Unix socket 绝对路径或 Windows 管道名 |
| `origin` | string | `http://127.0.0.1:<port>`，无尾斜杠 |
| `features` | string[] | 建议能力 id，如 `sessions.fork`、`goal.control` |

读取规则：

- 必须是普通文件，不能是符号链接或 reparse point，owner 必须是当前用户
- `v` / `protocol` 不兼容、`home` 不一致、`origin` 不是 loopback HTTP、`transport` 与平台不符（Windows `pipe`，Unix `unix`），一律视为无效
- pid 不存活、控制口连不上、进程映像不是 host，视为 stale
- `boot_id` 变化说明 host 重启了；`instance_id` 不变说明还是同一份 home
- stale 记录可以当不存在；下一个启动者在 home 锁内覆盖它
- 适配器绝不写这个文件

## 4 控制通道

- Unix：`AF_UNIX` + `SOCK_STREAM`；两端读 peer 凭据（Linux `SO_PEERCRED`，macOS `getpeereid` 或 `LOCAL_PEERCRED`），要求 peer uid 等于自己的 euid；socket 文件 0600，所在目录 0700
- Windows：byte-mode 双工命名管道；host 侧 DACL 只给当前用户，`PIPE_REJECT_REMOTE_CLIENTS`
- Windows 服务端校验：`GetNamedPipeClientProcessId` → `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` → token user SID 必须等于 host 用户
- Windows 客户端建议：`GetNamedPipeServerProcessId`，确认服务端映像是安装目录里的 host
- 帧：UTF-8 NDJSON，一行一个 JSON 对象，LF 结尾，无 BOM；空行忽略
- 单行上限 64 KiB；超长、非 UTF-8、非 object 都是协议错误并断连
- 请求带非空字符串 `id`，同一连接内唯一；host 原样回显；通知没有 `id`
- 可以流水线；host 按接收顺序处理；控制消息都很短
- 超时：connect 2 s；连接后 5 s 内必须 `hello`；写 5 s；30 s 没有续租就断
- 并发控制连接上限建议 32；超出返回 `too_many_clients`
- EOF、协议错误、租约过期、`bye` 都会释放租约并吊销 token

## 5 消息

信封：

```json
{"id":"1","method":"hello","params":{}}
{"id":"1","result":{}}
{"id":"1","error":{"code":"invalid_params","message":"...","data":{}}}
{"method":"notice","params":{"code":"...","message":"..."}}
```

未知字段忽略；未知方法 `unknown_method`；参数错误 `invalid_params`；每个带 `id` 的请求恰好一个响应；通知不响应

### 5.1 hello

连接上的第一个请求；同一连接第二次 `hello` 是 `invalid_params`

```json
{"id":"1","method":"hello","params":{
  "protocol":1,
  "client":"adapter",
  "client_version":"0.1.0",
  "pid":4242,
  "home":"/home/u/.reasonix-rs",
  "request_scopes":["read","prompt","approve"],
  "bootstrap_token":"<可选，64 hex>"
}}
```

- `client`：`shell` / `adapter` / `cli` / `observer`；未知值按 `observer`
- `bootstrap_token` 只在 `client` 为 `shell` 时接受，且必须是当前 live 的 bootstrap token；否则 `peer_rejected`
- bootstrap token 跟 host 同生命周期，除非被 exchange；非 shell 的 spawner（adapter、cli）读到 handshake 后必须丢弃，不落地、不使用
- 第二个 shell 没 spawn host 时，只能靠 peer 映像在 host 安装目录、不可 world-writable、映像名是产品 shell 来拿 `admin`

响应：

```json
{"id":"1","result":{
  "protocol":1,
  "host_version":"1.0.3",
  "instance_id":"...",
  "boot_id":"...",
  "origin":"http://127.0.0.1:5273",
  "token":"<64 小写 hex>",
  "token_id":"...",
  "scopes":["read","prompt","approve"],
  "expires_at_ms":1796932800000,
  "heartbeat_ms":10000,
  "lease_ttl_ms":30000,
  "features":["sessions.fork","goal.control"],
  "limits":{"max_line_bytes":65536,"max_control_clients":32}
}}
```

host 返回 `request_scopes` 的子集；适配器不能声明自己 scope 覆盖不了的能力

错误：`peer_rejected`、`wrong_home`、`incompatible_protocol`、`not_ready`、`too_many_clients`、`invalid_params`

### 5.2 lease

每 `heartbeat_ms` 一次；host 会把 TTL 压到自己的上限

```json
{"id":"2","method":"lease","params":{"token_id":"...","ttl_ms":30000}}
{"id":"2","result":{"expires_at_ms":1796929230000}}
```

到期未续租：释放租约、断连、`lease_expired`
错误：`unknown_token`、`token_expired`、`lease_expired`

### 5.3 refresh

在 token 到期前刷新，建议 80% TTL

```json
{"id":"3","method":"refresh","params":{"token":"<当前 token>"}}
{"id":"3","result":{"token":"<新 token>","token_id":"...","expires_at_ms":1796935680000}}
```

旧 token 在原到期时间前仍然有效；已过期就重新 `hello`
refresh 保持 scopes，租约迁到新 `token_id`，后续 `lease` 用新 id
错误：`unknown_token`、`token_expired`

### 5.4 bye

```json
{"id":"4","method":"bye","params":{"token_id":"..."}}
```

host 释放租约、吊销 token、关闭连接；响应可以为空

### 5.5 host 通知

```json
{"method":"shutdown","params":{"reason":"upgrade","grace_ms":5000}}
```

`reason`：`upgrade` / `idle` / `signal` / `admin`
适配器收到后停止发新请求，等在途请求结束，关闭连接

```json
{"method":"notice","params":{"code":"host_degraded","message":"...","data":{}}}
```

### 5.6 客户端 shutdown

只有 `admin` 能发；适配器不发

```json
{"id":"5","method":"shutdown","params":{"grace_ms":5000,"force":false}}
```

错误：`scope_denied`、`invalid_params`

### 5.7 错误码

| code | 含义 | 可重试 |
| --- | --- | --- |
| `bad_json` | 不是 JSON object | 否 |
| `line_too_long` | 单行超过 64 KiB | 否 |
| `unknown_method` | 方法不存在 | 否 |
| `invalid_params` | 字段缺失、类型错、前后矛盾 | 否 |
| `peer_rejected` | OS 对端身份不是当前用户 | 否 |
| `wrong_home` | hello 的 home 与 host 不一致 | 否 |
| `incompatible_protocol` | 协议主版本不支持 | 否 |
| `not_ready` | host 正在启动或 drain | 是 |
| `too_many_clients` | 控制连接达到上限 | 是 |
| `scope_denied` | token 没有该 scope | 否 |
| `unknown_token` | token id 不存在 | 否 |
| `token_expired` | token 已过期 | 是，重新 hello |
| `lease_expired` | 租约未续 | 是，重新 hello |
| `internal` | host 内部错误 | 视情况 |

错误 `message` 只做诊断，不解析；`data.retryable` 可以显式给可重试性

## 6 scope

| scope | 数据面范围 |
| --- | --- |
| `read` | 所有 GET 与 SSE：status、sessions、events、trajectory、todos、context、tree、runtimes、providers、models |
| `prompt` | 会话变更：submit、cancel、steer、follow-up、interrupt、new、compact、rewind、fork、model/effort/goal、runtime close、attachments |
| `approve` | 决策：approval、question、plan review |
| `admin` | 设置/配置写、更新安装/重启、workspace 增删移、扩展或 MCP 安装/删除、设备配对、host shutdown |

授予策略：

- `shell`：`read` / `prompt` / `approve`；只有 peer 映像在 host 安装目录下、不可 world-writable、且映像名是产品 shell 时才给 `admin`
- `adapter`：`read` / `prompt` / `approve`，永远没有 `admin`
- `cli`：`read` / `prompt` / `approve`，没有 `admin`
- `observer` 或未知：只有 `read`

适配器按拿到的 `scopes` 收缩能力：

- 没有 `approve`：不声明 `interaction.approvals`、`interaction.questions`、`interaction.plan_review`
- 没有 `prompt`：不声明 `prompt.send`、`prompt.delivery`、`prompt.attachments`
- 没有 `read`：直接失败，不进入 attached
- attach 成功或 scope 变化后发 `capabilities_changed`

## 7 适配器状态机

```text
启动 → Discover
  ├─ 有活 host → Connect → Hello → Attached
  └─ 没有/过期 → Spawn（允许时）→ Discover
Attached
  ├─ 每 10 s lease；80% TTL refresh
  ├─ 401 → refresh 一次 → 重试
  ├─ 控制断/租约丢 → Reconnecting
  ├─ host shutdown(upgrade|signal) → Reconnecting
  └─ host shutdown(idle|admin) → Closed
Reconnecting
  ├─ 250 ms .. 2 s 退避，重新发现 5 s
  ├─ 找到 → Attached（rebind）
  ├─ 没有且允许 → Spawn → Discover
  └─ 超时 → Closed
退出 → bye（不杀 host）
```

- `initialize` 不能同步等 host 冷启动；先回身份 + 能力，后台 attach；250 ms 内没 attached 才发 `interaction.suspend`“正在连接宿主…”，避免热 attach 闪一下
- attach 成功后再发 `capabilities_changed` + `resume`
- 两个客户端同时 spawn：home 锁选一个；输的那个 host 退出码 0、stderr `reasonix-studio-host: already_running`，适配器看到这行就重试发现，最多 5 s，绝不再 spawn 第二个
- host 的 `-page` 在启动时固定；TUI 先起且能找到 Studio 页面时也要带 `-page`；GUI 附着到 kernel-only host 时报告页面不可用，不起第二个 host
- `shutdown` 只 `bye` + 关连接，不发 kill；最后一个客户端 bye 且无运行回合时 host 直接退，异常断线/租约过期才等 10 min

## 8 适配器代码改动

新增：

- `src/discovery.rs`：读 `<home>/runtime/host.json`，校验 owner/mode/`v`/`protocol`/`home`/`origin`，判断 stale，返回 `Endpoint`
- `src/control.rs`：连 UDS/pipe，`hello` / `welcome` / `lease` / `refresh` / `bye`，10 s 心跳，80% 刷新，断线重连，错误码映射到 `AdapterError`

修改：

- `src/config.rs`：删 `no_gui_hook`；`host_bin` 默认同目录 `reasonix-studio-host`（Windows `.exe`）；`host_home` 改为设 `REASONIX_RS_HOME`
- `src/main.rs`：删 `--no-gui-hook`；加可选 `--host-socket`（覆盖发现，调试用）；`--host-bin` 仍只从命令行/用户配置来
- `src/host.rs`：保留 spawn 和 stdout 握手；新增 `discover()`；`shutdown` 先 `bye` 再关 stdin 租约，不杀子进程；`already_running` 当 attach 信号；spawn 时读到 handshake 只为解除管道阻塞，bootstrap token 不落地、不使用，数据面 token 走 control welcome；host 安装目录有 page/dist 时带 `-page`，没有就 kernel-only
- `src/adapter.rs`：`LinkMode` 四态 `Owned/Hooked/Handover/Takeover` → `Discovering/Attached/Reconnecting`；`initialize` 非阻塞；删 GUI supervisor；`gui_link_enabled` 删
- `src/client.rs`：token 来自 `control welcome`，不再从 host stdout 或内存扫描来；加 `X-Reasonix-Client` 头；401 只刷新一次
- `src/reasonix/runtime.rs`：只在 host 崩溃/升级（`boot_id` 变化）时 `Reconnecting → rebind`；`suspend` 文案改“宿主重启中”
- `src/reasonix/projection.rs`：处理 `rewind_changed`（现在丢弃，共存下是真 bug）；接受别的客户端批准/发消息/建删会话；`session.list` 刷新
- `src/bin/fake_studio_host.rs`：加控制 socket、门牌、租约、token 过期/401、双客户端
- `Cargo.toml`：删 Windows 进程表/内存扫描/`GetExtendedTcpTable` 相关 `windows-sys` feature；只保留管道客户端实际用到的

删除：

- `src/link.rs` 的 Windows 进程分组、`GetExtendedTcpTable`、64-hex 内存扫描、GUI 父子判断
- `src/process.rs` 的“等旧 host 退出/超时强杀”路径（发现 + home 锁已经解决）
- `LinkMode::{Hooked, Handover, Takeover}`、`gui_link_enabled`、`set_probe`
- `--no-gui-hook`、30 s 让位、1 s 双 host 重叠

## 9 跨客户端四件事

1. 别的客户端批准了本端的审批：`decision_receipt` 清 pending，补测试
2. 别的客户端 rewind/fork：`rewind_changed` 不能丢，截断或 rebuild；重建后向前端发 `stream_rebuilt`
3. 别的客户端新建会话，或宿主暴露的删除/重命名：`session.list` 刷新
4. 两边同时发：host 串行化或 409 `busy.session_running`；TUI 显示“另一个客户端正在运行”，不当协议错误

## 10 测试

适配器：

- 发现：无记录、活记录、stale 记录、wrong-home 记录、坏 owner/mode
- attach：不 spawn 直接附着；spawn 竞争 `already_running`；5 s 重试窗口
- token：refresh、过期后 401、重新 hello、旧 token 到期前仍可用
- 租约：心跳、断连释放、host 零租约后退出
- 跨客户端：`decision_receipt`、`rewind_changed`、session list 刷新、并发 submit 409
- 安全：不存在 token 文件回退、不存在内存扫描、不在 argv/URL/日志里出现 token

host（内核侧）：

- 记录原子写/删、owner/mode、stale takeover
- home 锁、`already_running`、启动失败不留记录
- `hello` / `lease` / `refresh` / `bye`、token/租约过期
- scope 拒绝、双客户端 fan-out、审批 first-wins、rewind 广播
- 干净退出删记录，崩溃留记录

跨仓 e2e：

- 一个 host + 一个 Studio shell + 一个 TUI adapter + 一个会话
- 两边看同一条流；一边批准，另一边清 pending
- 一边 rewind，另一边 rebuild
- 一边退出，另一边继续；最后一个退出，host drain 并删记录

## 11 默认值

| 常量 | 值 |
| --- | --- |
| `connect_timeout_ms` | 2000 |
| `hello_timeout_ms` | 5000 |
| `heartbeat_ms` | 10000 |
| `lease_ttl_ms` | 30000 |
| `token_ttl_ms` | 3600000（只用于控制面签发的客户端 token） |
| `bootstrap_grace_ms` | 60000 |
| `token_refresh_ratio` | 0.8 |
| `idle_grace_ms` | 600000 |
| `shutdown_grace_ms` | 5000 |
| `discovery_wait_ms` | 5000 |
| `host_start_timeout_ms` | 60000 |
| `max_line_bytes` | 65536 |
| `max_control_clients` | 32 |

## 12 版本与兼容

- 记录 `v: 1`；控制 `protocol: 1`
- 主版本不支持：`incompatible_protocol`，`data` 带双方版本
- 未知字段忽略；未知方法 `unknown_method`；未知 `features` 忽略
- 新 minor 客户端只在所有消息都能被旧 host 理解时 attach；否则报版本不匹配，不起第二个 host

## 13 安全补充

- data-plane 仍是 loopback-only；`http.md` §2.6 的 Host/Origin/无 CORS 规则不变
- token 只走 `reasonix_token` cookie；loopback gate 只认 cookie，不认 Bearer 或 query
- SSE 在打开时授权；token 过期不关已开的流，重连用当前 cookie
- 记录文件 0600、目录 0700、owner 当前用户；拒绝 symlink/reparse/foreign owner/world-readable
- home 锁是完整性边界，host 整个生命周期持有
- token 32 字节随机、64 hex、TTL 1 h、常数时间比较、不落日志
- 同用户进程在信任边界内；控制通道不防同用户恶意进程

## 14 示例

```text
C: {"id":"1","method":"hello","params":{"protocol":1,"client":"adapter","client_version":"0.1.0","pid":4242,"home":"/home/u/.reasonix-rs","request_scopes":["read","prompt","approve"]}}
S: {"id":"1","result":{"protocol":1,"host_version":"1.0.3","instance_id":"7f3c","boot_id":"b2a1","origin":"http://127.0.0.1:5273","token":"<64 hex>","token_id":"c1","scopes":["read","prompt","approve"],"expires_at_ms":1796932800000,"heartbeat_ms":10000,"lease_ttl_ms":30000,"features":["sessions.fork","goal.control"],"limits":{"max_line_bytes":65536,"max_control_clients":32}}}
C: {"id":"2","method":"lease","params":{"token_id":"c1","ttl_ms":30000}}
S: {"id":"2","result":{"expires_at_ms":1796929230000}}
C: {"id":"3","method":"refresh","params":{"token":"<64 hex>"}}
S: {"id":"3","result":{"token":"<new 64 hex>","token_id":"c2","expires_at_ms":1796935680000}}
C: {"id":"4","method":"bye","params":{"token_id":"c2"}}
```

示例只约束形状，不约束数值

## 15 迁移顺序

1. 内核 host：控制协议 + 发现记录 + home 锁 + 租约 + scope
2. `fake_studio_host`：同一套控制面，供适配器测试
3. 适配器：`discovery.rs` + `control.rs`，`initialize` 非阻塞
4. 删 `link.rs` 扫描、`process.rs` 接管、`LinkMode` 旧三态
5. 双客户端 e2e：GUI 先起 / TUI 先起 两个方向
6. 文档：`architecture.md` 的 hook/让位段改成发现 → 控制 → 刷卡

## 16 不做

- 不用共享内存做发现/认证；共享内存不认人，不能当门禁
- 不把 token 写进门牌或 token 文件
- 不扫进程内存找 token
- 不在退出时杀 host
- 不为了 TUI 再起第二个 host
- 不给 adapter `admin`
