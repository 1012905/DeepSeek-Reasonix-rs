# reasonix-adapter

rikka-tui 与 Reasonix Studio host 之间的独立 Rust 适配器，实现 agent-tui 适配器协议 v2

## 能力

- 对话流、推理与工具调用
- 提示词投递：steer、follow-up、interrupt
- 审批、问卷与计划评审；宿主让位/接管期间让前端挂起并显示加载圈
- 模型目录、会话内切换与思考等级
- 供应商与模型管理：读取 `/providers`、保存/删除供应商、用草稿地址探测候选模型；模型元数据随供应商一起保存，不单独声明 `models.edit`
- 会话列表、新建、附着回放、打断、压缩、回退与分叉对话；多会话停放与运行中切换
- 待办、子代理、状态字段、用量与事件时间戳
- 会话目标：状态与进度快照、`goal.set/pause/resume/clear`；续跑由宿主自己循环，适配器不声明 `goal.budget`。宿主的控制端点只登记目标，首轮在下一句用户输入后开始

宿主没有 rename/delete、agent 目录、适配器命令、文件补全、图片与 diff，因此适配器不声明这些能力，对应方法返回 `-32011`。

`session.rewind` 只回退对话，传宿主的 `scope: conversation`，不提供代码回滚与撤销。回退边界是 `turn:<msgIndex>`，用检查点的 `msgIndex` 换出宿主回合号；运行中、没有检查点、压缩过远的回合由宿主拒绝，原因原样透出。

`session.fork` 把 `at` 回合末尾（含该回合）之前复制成新会话，走宿主的 `POST /rt/<id>/branch/at`，只复制对话、不复制工作区文件。源会话不动，分支标题默认 `<原标题> · fork`；运行中仍可分叉更早的已完成回合，正在跑的回合、没有检查点、无法分叉的会话由宿主拒绝。

## 与 Studio GUI 共存

> 控制面契约见 [docs/host-control.md](docs/host-control.md)。host 是 per-home 单实例，适配器走发现 → 控制口 → 短期 token；下面的 hook/让位/接管是迁移前状态

默认不设置 `REASONIX_RS_HOME`，host 用平台默认数据目录，与 Reasonix Studio GUI 共用同一份会话与配置

- 启动时 GUI 已在运行：Windows 上从 GUI 进程 hook 到它的 host（端口 + 内存里的 token），直接复用，不再 spawn；GUI 正在启动时最多重试 5 秒（TUI 握手超时是 10 秒）
- 启动时 GUI 没运行：spawn 一个自己的 host，数据目录仍是共用的
- TUI 运行中 GUI 启动：立刻停自己的 host 让位，等待并 hook GUI 的 host；30 秒还连不上就向 TUI 报错，并继续在后台等待 GUI
- GUI 退出：hook 的 host 随之退出，适配器自动 spawn 自己的 host 接管，按会话路径在新 host 上重新打开已附着的会话（新 runtime 编号对 TUI 透明）

hook 按 `reasonix-studio-host.exe` 的父进程定位 shell，并从该进程内存取 token，因此 Electron（原版）与 Tauri（desktop-tauri）两种 shell 都适用，不依赖 GUI 的可执行文件名；适配器自己 spawn 的 host（含其他适配器实例）不算 shell；两个 GUI 同时运行不在支持范围内

让位与接管期间适配器发 `interaction.suspend`：TUI 进入全屏挂起并显示当前阶段文案；连接恢复后发 `resume`。等待或失败时只更新文案，不换挂起 id

GUI 启动到 TUI 让位之间有最多约 1 秒的重叠窗口，两个 host 会短暂共用同一份数据

hook 依赖进程内存扫描，仅 Windows 可用；其他平台始终 spawn 自己的 host

`--host-home <DIR>` 显式指定另一份数据目录，此时不与 GUI 共用连接（不 hook、不让位）；`--no-gui-hook` 用于测试或排障，强制 spawn 自己的 host

## 测试

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```
