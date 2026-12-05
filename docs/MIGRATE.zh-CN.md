# 迁移到 Reasonix Studio (Rust)

Reasonix Studio (Rust) 是独立产品：安装目录、应用标识和数据目录都和上游 `Reasonix Studio` 分开。迁移只做导入，不删除、不覆盖原来的数据；两个产品可以同时装在一台机器上。

先分清三组位置：

- 上游 `Reasonix Studio` / 1.x：程序在 `%LOCALAPPDATA%\Programs\Reasonix Studio`，数据在 `~/.reasonix`（Windows 为 `%APPDATA%\reasonix`）。
- `Reasonix Studio (Rust)` 0.10.0：程序在 `%LOCALAPPDATA%\Programs\Reasonix Studio (Rust)`，数据在 `~/.reasonix-rs`。
- 0.9.0 / 0.3.0 旧版：使用旧安装器路径；0.3.0 是 Legacy（仅回退），数据在旧目录 `~/.reasonix`。

`0.9.0` 已撤包，`0.3.0` 仅作回退（Legacy），`0.10.0` 是当前版本。下面按四件事说明：从 0.3.0 升级、从上游导入、从 0.9.0 回退、以及两个产品并存。

升级链条是固定的：**0.9.0 已撤包** → **0.3.0 是唯一可用的手动过渡版本** → 在 0.3.0 上覆盖安装 0.10.0 → 确认新数据可用之后再删除备份。

## 一、从 0.3.0 升级到 0.10.0

这是**一次性手动升级**，不是自动更新。已装 0.3.0 的用户直接双击 0.10.0 安装包。

这里的“覆盖安装”不是把旧应用原地替换：0.10.0 装到独立的 `%LOCALAPPDATA%\Programs\Reasonix Studio (Rust)` 目录；安装前先自动备份旧的 `~/.reasonix` 数据目录，随后卸载 0.3.0；首次启动时从备份导入会话和配置到 `~/.reasonix-rs`。安装器按下面的顺序处理：

1. 安装前自动备份旧的 `~/.reasonix` 数据目录。
2. 安装 `Reasonix Studio 0.10.0 (Rust)` 到 `%LOCALAPPDATA%\Programs\Reasonix Studio (Rust)`，随后卸载 0.3.0。
3. 首次启动选择“从 0.3.0 导入”，会话和配置进入 `~/.reasonix-rs`。

正常情况不需要手动做任何一步。若自动流程失败，才按手动步骤：先备份 `~/.reasonix`，卸载 0.3.0，安装 0.10.0，首启时导入。

安装器自动备份的旧数据目录会保留在磁盘上。导入成功、旧会话能正常打开之后，再删除该备份；确认新数据在 `~/.reasonix-rs` 可用之前，先不要删除。

升级完成后，后续版本改为应用内自动更新；0.10.0 本身不会自动从 0.3.0 升上来。

## 二、从上游 Reasonix Studio 导入

适用于你原来用的是上游 `Reasonix Studio` 或 1.x，想在新产品里继续用同一批会话和配置。0.10.0 不会原地升级上游应用，也不会写入上游的数据目录。

### 首启向导（推荐）

1. 退出上游 `Reasonix Studio`，也退出所有还在跑的 `reasonix` 进程。
2. 先备份上游数据目录。macOS / Linux 执行 `cp -R ~/.reasonix ~/.reasonix.upstream-backup`；Windows 在 PowerShell 执行 `Copy-Item "$env:APPDATA\reasonix" "$env:APPDATA\reasonix.upstream-backup" -Recurse`。
3. 安装 `Reasonix Studio (Rust) 0.10.0`。安装目录是 `%LOCALAPPDATA%\Programs\Reasonix Studio (Rust)`，不会覆盖上游的 `%LOCALAPPDATA%\Programs\Reasonix Studio`。
4. 第一次启动时选择“从上游导入”。向导会读取上游数据目录，把会话、配置和凭据复制到 `~/.reasonix-rs`。
5. 打开一个旧会话确认内容完整。上游目录仍然保留，可以随时回退。

### 命令行导入

不想走向导，或要在脚本里做，用导入器：

```bash
reasonix-rs import --from ~/.reasonix
```

Windows 上把来源换成 `%APPDATA%\reasonix`：

```powershell
reasonix-rs import --from "$env:APPDATA\reasonix"
```

导入是复制，不是移动：来源目录不会被改写。导入完成后，新数据在 `~/.reasonix-rs`，上游仍读 `~/.reasonix`。

## 三、从已撤包的 0.9.0 回退到 0.3.0

0.9.0 新建会话没有输入框，版本检查也失败，已经撤包。它写出的数据 schema 比 0.3.0 新，**0.3.0 读不了**，所以不能在原数据目录上直接降级。按下面顺序做，普通用户也能照做：

1. 完全退出 0.9.0，确认任务管理器 / 活动监视器里没有残留进程。
2. 备份旧数据目录 `~/.reasonix`。macOS / Linux：
   ```bash
   cp -R ~/.reasonix ~/.reasonix.backup-090
   ```
   Windows PowerShell：
   ```powershell
   Copy-Item "$env:APPDATA\reasonix" "$env:APPDATA\reasonix.backup-090" -Recurse
   ```
3. 让 0.3.0 从空目录开始：把旧目录改名，或清空它。改名更安全，随时可以取回：
   ```bash
   mv ~/.reasonix ~/.reasonix.old-090
   ```
   ```powershell
   Rename-Item "$env:APPDATA\reasonix" "reasonix.old-090"
   ```
4. 从 [`studio-v0.3.0`](https://github.com/1012905/DeepSeek-Reasonix-rs/releases/tag/studio-v0.3.0) 安装 0.3.0。它会新建一个干净的 `~/.reasonix`，不要去指向刚才的备份。
5. 不要手动把备份复制回 `~/.reasonix`。0.3.0 读不了 0.9.0 的 schema，复制回去只会再次打不开。
6. 0.10.0 是当前版本，直接安装它，再用导入器从备份取回：
   ```bash
   reasonix-rs import --from ~/.reasonix.backup-090
   ```
   Windows：
   ```powershell
   reasonix-rs import --from "$env:APPDATA\reasonix.backup-090"
   ```
7. 导入成功后打开旧会话，确认内容完整、能正常打开。确认新数据在 `~/.reasonix-rs` 可用后，再删除备份目录 `~/.reasonix.backup-090`（Windows 为 `%APPDATA%\reasonix.backup-090`）；确认之前先不要删除。

0.3.0 的更新器不会被喂 0.10.0；从 0.3.0 到 0.10.0 只能手动升级一次。0.10.0 之后，应用内自动更新。

## 四、两个产品并存

`Reasonix Studio (Rust)` 和上游 `Reasonix Studio` 可以同时安装、同时运行：

- 安装目录不同：上游是 `%LOCALAPPDATA%\Programs\Reasonix Studio`，新产品是 `%LOCALAPPDATA%\Programs\Reasonix Studio (Rust)`。
- 数据目录不同：上游继续用 `~/.reasonix`，新产品用 `~/.reasonix-rs`。
- 应用标识不同：0.9.0 的 identifier 已经变过，不能把 0.9.0 原地升级成 0.10.0；需要重新安装，再通过导入器取回数据。
- 不要用符号链接把两个数据目录合并，也不要把同一个目录同时指给两个产品。导入器做的是复制，来源目录保持只读。
- 0.3.0 和 0.9.0 都使用旧的 `~/.reasonix`，这两者不能共用同一份数据。0.3.0 到 0.10.0 的受支持路径会卸载 0.3.0；只有 0.10.0 与上游 `Reasonix Studio` 是明确支持的并存组合。

升级到 0.10.0 之后，日常只需要记住三个位置：程序在 `%LOCALAPPDATA%\Programs\Reasonix Studio (Rust)`，数据在 `~/.reasonix-rs`，命令行入口是 `reasonix-rs`。旧目录 `~/.reasonix` 只在导入或回退时出现。
