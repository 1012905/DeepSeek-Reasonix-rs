# 握手、限制与生命周期

适配器进程的一生：`initialize` 定协议版本与上限，随后是请求与事件，最后 `shutdown` 收尾；本页还定义 `Limits` 与全局生命周期事件

## 1. 握手时序

1. 前端拉起适配器子进程，监听 stdout / stderr
2. 第一帧必须是 `initialize` 请求；前端在收到应答前不发送其他请求
3. 适配器回 `initialize` 应答：协议版本、身份、能力声明、上限
4. 适配器可以发 `initialized` 事件，不早于 `initialize` 应答
5. 进入正常请求与事件交换；能力变化随时用 `capabilities_changed` 广播

10 秒未应答视为启动失败，stderr 尾部进入错误信息；进程随后被终止

## 2. 方法

### `initialize`

能力：无（首帧，唯一一次） ｜ 应答：`{protocol, adapter, capabilities, limits}`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `protocol` | `{major: u16, minor: u16}` | 是 | 前端协议版本，当前 `2.0` |
| `client` | `{name: string, version: string}` | 是 | 前端身份，默认 `agent-tui` 加版本号 |
| `limits` | `Limits` | 是 | 前端侧上限，默认每会话 64 条在途事件、blob 单对象 16 MiB |

**应答**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `protocol` | `{major, minor}` | 是 | 适配器协议版本，`major` 必须与前端一致 |
| `adapter` | `{id: string, name: string, version: string}` | 是 | 适配器身份，用于界面署名与诊断 |
| `capabilities` | `string[]` | 是 | 能力声明集，见 [capabilities.md](./capabilities.md)；空数组合法 |
| `limits` | `Limits` | 是 | 适配器侧上限 |

**规则**

- `major` 不同即不兼容：适配器回 `-32010`，`data` 带 `{peer, local}`，然后退出；前端从 result 里发现 `major` 不同也同样拒绝启动。`minor` 差异允许
- `capabilities` 与 `limits` 是适配器自报；在途水位取两侧较小值且不小于 1（见 [events.md](./events.md#6-流控)），blob 单对象上限取适配器值（见 [files.md](./files.md)）

### `shutdown`

能力：无 ｜ 应答：`null`

**参数** 无（`{}`）

**规则**

- 前端退出前发送，等 2 秒；适配器应答 `null` 后应尽快以 0 退出
- 前端发过 `shutdown` 后，退出码 0 或进程被信号结束都算体面退出；非 0 退出码算异常；未发 `shutdown` 就退出算崩溃
- 适配器可以省略 `exited` 事件；真发出来，前端立即按该退出码结束，与实际进程退出取先到者

## 3. 对象

### `Limits`

`{max_inflight_events_per_session: u32, max_blob_bytes: u64}`

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `max_inflight_events_per_session` | `u32` | 每会话已投递未确认事件的上限；两侧取小且不小于 1 |
| `max_blob_bytes` | `u64` | 单 blob 字节上限；前端按适配器值拒绝更大的 blob 引用 |

## 4. 超时

前端默认，不可由适配器修改：

| 场景 | 超时 |
| --- | --- |
| 握手（`initialize`） | 10 秒 |
| 普通方法 | 10 秒 |
| `session.attach` | 30 秒 |
| `flow.pause` / `flow.resume` | 10 秒 |

超时的普通方法以 `TimedOut(method)` 结束，由前端转成错误提示

## 5. 事件

### `initialized`

作用域：全局 ｜ 能力：无

负载 `{adapter, capabilities}`

- 身份与能力的可选广播，字段与 `initialize` 应答的对应部分等价
- 不要早于 `initialize` 应答

### `capabilities_changed`

作用域：全局 ｜ 能力：无

负载 `{capabilities}`

- 能力整份快照，不是增量；随时可发

### `exited`

作用域：全局 ｜ 能力：无

负载 `{code?}`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `code` | `i32` | 否 | 退出码，可为 `null` |

- 前端收到即结束，与实际进程退出取先到者；可省略不发
