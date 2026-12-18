# 事件、序号与流控

适配器只通过 `event` 通知向前端推状态；本页定义事件信封、通用事件 `notice`、序号与回放机制，以及 `flow.pause` / `flow.resume` 流控。各模块事件的具体负载在所属模块文档

## 1. 事件信封

适配器只发 `event` 通知：

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `seq` | `u64` | 会话级事件必填 | 会话内单调递增的事件序号；全局事件必须省略 |
| `at_ms` | `u64` | 否 | 适配器侧墙钟毫秒；声明 `events.timestamp` 时提供 |
| `event` | `AdapterEvent` | 是 | `kind` 判别的负载 |

- 全局事件不带 `seq`，也不进回放
- 会话级事件必须带 `seq`，回放收录除 `stream_rebuilt` 外的全部会话级事件
- 全局事件共 6 种：`initialized` / `capabilities_changed` / `exited` 见 [lifecycle.md](./lifecycle.md)，`suspend` / `resume` / `exit_request` 见 [interaction.md](./interaction.md)
- 27 种事件的作用域与能力门速查见 [README](./README.md#42-事件索引)

## 2. 通用事件

### `notice`

作用域：可选会话（带 `session` 要 `seq`） ｜ 能力：无

负载 `{session?, code, params}`

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 否 | 指向的会话；带它即会话级事件，进回放 |
| `code` | `string` | 是 | 稳定机器码 |
| `params` | `{string: string}` | 是 | 插值用字符串键值 |

`code` 为 `stream_rebuilt` 时语义特殊，见第 5 节

## 3. 序号

- 每个会话独立编号，正常事件从 1 开始；`0` 只作为 attach 的起始游标（`stream_rebuilt` 例外，见第 5 节）
- 除 `stream_rebuilt` 外，会话级事件每发一条就分配下一个 `seq`，包括 `session_created`、请求、待办、压缩与 `error.session` 事件
- 除 `stream_rebuilt` 与终止事件外，`seq` 必须严格递增；前端丢弃 `seq` 不大于已应用值的事件（终止事件例外，见 [chat.md](./chat.md#2-回合规则)）
- 缺口按数值判断：期望 `last + 1`，来的是更大的值就是缺口

## 4. 回放与缺口修复

- 声明 `sessions.replay` 后，前端通过 `session.attach` 分页拉历史；每页处理完再用 `next_cursor` 拉下一页，直到缺省（方法见 [sessions.md](./sessions.md)）
- attach 期间实时事件进入缓冲，页应用完后再按 `seq` 去重追加
- 缺口修复：会话已附着、投影完整、声明了 replay、且当前没有 attach 在途时，前端用最后已应用 `seq` 作为游标重新 attach；适配器必须能接受这种数字游标
- 不满足修复条件（例如没有 replay、投影已裁剪、正在 attach）时，前端只把 `seq` 推到最后值并记一次缺口，不阻塞实时流
- 回放要还原所有可见内容：`session_created`、正文、思考、工具调用与结果、diff、图片引用、请求生命周期、待办/子代理/状态字段快照、回合收尾
- 删除、分叉、回退后，回放必须与新状态一致；分叉的历史复制到新会话，`seq` 独立重排

## 5. `stream_rebuilt`

适配器重排某会话的 `seq`（常见于回退后重建回放）时，必须广播 `notice`，`code` 为 `stream_rebuilt`，`session` 指向该会话：

- 仍按会话级事件带 `seq`，但前端不做去重，也不推进 `last_seq`；可以是任意值（含 0）
- 只发在线前端，不进回放
- 已附着的前端会清空该会话投影并从 0 重新 attach；正在 attach 的前端会在收尾后重来；未附着的前端忽略
- 不发这条，在线前端会继续按旧序号把新回放当重复丢掉

## 6. 流控

- 前端按会话统计「已投递未确认」的事件数；水位取两侧声明较小值且不小于 1（`Limits.max_inflight_events_per_session`，见 [lifecycle.md](./lifecycle.md#3-对象)）
- 达到水位发一次 `flow.pause`，降到水位一半（含）以下再发一次 `flow.resume`；只影响该会话
- 适配器收到 `pause` 后应停止该会话的新增量；已经在管道里的帧可以继续到达，前端会收下
- `pause` / `resume` 的应答只用于确认，超时不重发；全局事件不计数，`session_removed` 会清掉该会话计数
- 适配器应优先按会话节流，而不是全局停写

### `flow.pause`

能力：无（前端自动发送） ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 该会话未确认事件到水位，适配器停止新增量 |

### `flow.resume`

能力：无（前端自动发送） ｜ 应答：`null`

**参数**

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `session` | `string` | 是 | 水位降到一半或以下，可以继续；只影响该会话 |

**规则** 应答不改变水位、不重发
