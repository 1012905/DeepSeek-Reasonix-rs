# agent_send 用法

给一个会话发提示词。阻塞返回：受理回执作为工具结果直接返回；之后对方的变化通过子代理事件注入

## 写法

```text
<｜rcip_start｜>
<｜agent_send_start｜>
{"session": "s-2", "text": "先写测试", "mode": "auto"}
<｜agent_send_end｜>
<｜rcip_end｜>
```

- `session` 与 `text` 必填；不能发给调用者自己，需要提问就写在自己的回复里
- `mode` 可选：
  - `auto`（缺省）运行中排队、空闲直开新回合
  - `queue` 排在当前回合之后
  - `steer` 插进当前回合
  - `restart` 打断当前回合并立刻从这句话开新回合，排队保留
- 返回 `{"accepted":true,"session":"s-2"}`；同步失败直接回错误码，异步失败以 `effect_failed` 通知
- 排队需要 `prompt.delivery`，插入与重开不需要
