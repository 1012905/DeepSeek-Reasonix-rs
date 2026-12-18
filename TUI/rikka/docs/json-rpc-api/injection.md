# 注入面约定：MCP 与技能

MCP 服务器与技能的清单意图归前端，适配器只负责落到它自己的通道上；本页是 `mcp.*`（[mcp.md](./mcp.md)）与 `skills.*`（[skills.md](./skills.md)）共用的约定

## 1. 幂等

- `mcp.apply`、`skill.mount`、`skill.save` 都是幂等的：同一份清单重放一次等于没变

## 2. 差异基线

- `mcp.apply` 传的是「适配器自己管理的那一份」的整份快照，缺的即删除
- 差异基线是适配器自己的记账，不是 agent 侧列表——后者常常没有来源标记（OpenCode 的行只有 `id` / `status` / `title`）

## 3. 所有权

- 适配器只动它注入过的东西：`skill.save`、`skill.remove`、`skill.enabled` 碰到 agent 自带的技能一律按业务错误拒绝（`-32000`）

## 4. 能力按通道拆

- 能读（`mcp.list`）、能写（`mcp.manage`）、能会话级注入（`mcp.session`）是三件事
- 技能同理拆 `skills.manage` 与 `skills.mount`，因为有的后端能写内容却不能注册外部根，反之亦然

## 5. 持久性

- 持久性由前端清单负责：agent 侧不需要真持久，适配器在启动与能力恢复后重放一次即可等价
