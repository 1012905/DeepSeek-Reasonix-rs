# 传输与帧

适配器是前端拉起的子进程，stdin/stdout 是唯一通信面；本页定义帧格式、信封与坏帧判定，是所有模块的前提

## 1. 进程与流

- 适配器由前端拉起；一行一条 JSON，LF 结尾，UTF-8，不带 BOM，不得跨行美化
- stdout 只放协议帧；日志、进度、panic 走 stderr，前端保留尾部用于启动失败诊断
- 不支持 JSON-RPC 批量；不支持双向请求：只有前端发请求，适配器只回响应与发事件
- 前端一次监管一个适配器进程；进程退出即本次会话结束，不重连

## 2. 帧型

| 方向 | 帧型 | 约束 |
| --- | --- | --- |
| 前端 → 适配器 | request | `id` 非空字符串；`method` 见 [README 速查](./README.md#41-方法索引)；`params` 是对象 |
| 适配器 → 前端 | response | `id` 原样回传；`result` 与 `error` 恰有其一 |
| 适配器 → 前端 | notification | 只有 `event` 一个方法；不带 `id` |

一次请求与两条回帧的样子：

```json
{"jsonrpc":"2.0","id":"c1","method":"session.create","params":{"title":"demo"}}
{"jsonrpc":"2.0","id":"c1","result":{"session":{"id":"s-1","title":"demo","cwd":null,"status":"idle","updated_at_ms":1770000000000}}}
{"jsonrpc":"2.0","method":"event","params":{"seq":1,"event":{"kind":"session_created","meta":{"id":"s-1","title":"demo","cwd":null,"status":"idle","updated_at_ms":1770000000000}}}}
```

## 3. 信封规则

- `jsonrpc` 必须存在且为 `"2.0"`；其他值按坏帧
- request / notification 不得带 `result`、`error`；response 不得带 `method`、`params`
- `params` 省略等于 `{}`；显式 `null` 非法；必须是对象或数组，方法参数一律用对象
- request `id` 必须是非空字符串；response `id` 必须与请求逐字相同，只有解析失败才允许 `null`
- 未知 JSON 字段两侧都忽略；未知方法请求回 `-32601`
- 事件 `event.kind` 必须是已定义的枚举成员；解不开的 kind 按坏帧

## 4. 坏帧与协议故障

前端先向界面报一条全局 `error` 事件，再杀掉子进程：

- stdout 不是合法 JSON、信封非法、`jsonrpc` 不是 `"2.0"`
- 适配器向前端发 request，或发 `event` 以外的 notification
- response 的 `id` 为 `null`、同时带 `result` 与 `error`、或两者都没有
- 事件 `params` 解不开、`kind` 未知、会话级事件缺 `seq`、全局事件带 `seq`

迟到或对不上任何在途请求的响应直接丢弃；同一 `id` 只处理第一次

## 5. 文本安全

文本类内容只放纯文本，不得携带 ANSI、HTML、终端控制序列；链接只在用户手势后打开

此规则适用于所有面向展示的字符串字段：内容块正文、`notice` / `error` 文案、`suspend` / `exit_request` 的 `title` 与 `text`、`UiRequest` 的标题正文与选项标签
