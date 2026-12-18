# anti-doubao-sandbox

给豆包 CLI 配的注入器 + 沙箱删除绕过 DLL（全部 x64）：

| 产物（`dist\`） | 作用 |
|---|---|
| `doubao-injector.exe` | 通用注入器，只接收显式 DLL 路径 |
| `anti-doubao-sandbox.dll` | 沙箱删除绕过：删除不进回收站，直接进内核 |

---

## 构建

前置：Windows x64、MinGW-w64 gcc（x64）、CMake ≥ 3.20。

```bat
build.cmd
```

配置 `build\`、编译、把两个产物复制到 `dist\`。手工等价：

```powershell
cmake -S . -B build -G "MinGW Makefiles" -DCMAKE_BUILD_TYPE=Release
cmake --build build -j 8
```

产物静态链接 GCC 运行时，`dist\` 不依赖 `libgcc` / `libstdc++` / `libwinpthread`。

---

## 快速开始

```powershell
dist\doubao-injector.exe --list          # 看有哪些 doubao.exe

# 删除绕过：注 service 进程，并传播到它拉起的整棵进程树
dist\doubao-injector.exe --auto anti-doubao-sandbox.dll --propagate

# 只注当前已有的进程（不会覆盖之后新开的）
dist\doubao-injector.exe --all anti-doubao-sandbox.dll
```

生效时机：沙箱能力从**下一次删除**开始，当前正在跑的那轮不受影响。

`--all` 只覆盖执行那一刻存在的进程，而**每开一个新会话就是新的 `doubao.exe`**；
要连之后新开的进程一起覆盖，用 `--watch` 常驻（一个窗口挂着即可）。
已加载同名 DLL 的进程会自动跳过，进程退出后从记录里移除。

图形界面（可选）：`py manager.py`。
它会自己从当前目录 / `build\` / `dist\` 找齐两个组件。

> 如果 PATH 里的 `python` 指向豆包 CLI 自带的运行时（可能缺 tkinter/Tcl 资源），请用
> `py manager.py`，由 `py` 启动器挑选标准 Python。

---

## 注入器

不认识具体 DLL，只接收显式路径：

```
doubao-injector.exe --pid <PID> <dll> [<dll> ...] [选项]
doubao-injector.exe --auto <dll> [<dll> ...] [选项]
doubao-injector.exe --all <dll> [<dll> ...] [选项]
doubao-injector.exe --watch <dll> [<dll> ...] [--interval <ms>]
doubao-injector.exe <dll> [<dll> ...] "<完整命令行>"
doubao-injector.exe --list
```

| 目标写法 | 含义 |
|---|---|
| `<dll> ... "<完整命令行>"` | `CREATE_SUSPENDED` 启动新进程，挂起时注入再恢复 |
| `--pid <PID>` | 注入已运行的进程 |
| `--auto` | 最新的 `doubao.exe --type=service` |
| `--all` | 所有 `doubao.exe`（只覆盖执行那一刻存在的） |
| `--watch` | 常驻，新起的 `doubao.exe` 也自动注入 |
| `--list` | 列出候选进程与类型 |

| 选项 | 含义 |
|---|---|
| `--propagate` | 使用 `*StartPropagate` 入口；DLL 不支持时报「导出不存在」 |
| `--entry <name>` | 显式指定导出入口，调试用 |
| `--force` | 目标已加载同名 DLL 时仍调用入口（默认跳过） |
| `--interval <ms>` | `--watch` 轮询间隔，默认 1000，最小 100 |
| `-h, --help` | 帮助 |

行为细节：

- 目标里已有同名 DLL 时默认跳过，重复执行安全；
- 多个 DLL 按命令行顺序注入，任一失败返回非零；
- 32 位（WOW64）目标直接跳过并提示；
- 入口名从本地 DLL 导出表探测：`AntiDoubaoStart`，传播入口 `AntiDoubaoStartPropagate`

---

## anti-doubao-sandbox.dll

`aiep_sbox.dll`（AIEP SBox）是 Detours 风格的用户态拦截包，把 `NtDeleteFile` /
`NtCreateFile` / `NtSetInformationFile` / `NtClose` 的入口改成了 `E9 xx xx xx xx` 跳转，
导出表只有一个 `DetourFinishHelperProcess`，没有业务导出可挂。

所以本 DLL 不拆 Detours，而是：

1. MinHook 挂 `kernelbase!DeleteFileW` / `DeleteFileA` 和 `ntdll!NtDeleteFile`，在 Detours 链更外层接管；
2. 删除动作不调用任何被 Detours 的 API，改用运行时生成的 **syscall stub** 直接进内核；
3. syscall 号从磁盘上的 `%SystemRoot%\System32\ntdll.dll` 导出表读，不依赖被改过的内存镜像。

`--propagate` 额外挂 `kernelbase!CreateProcessW` / `CreateProcessAsUserW`：自己拉起的每个子进程
在创建后补一次远程注入，整棵进程树生效。`file_utils_host.exe` / `run_helper.exe` 会跳过。

---

## 日志与环境变量

```
%TEMP%\anti-doubao.log
```

一行一条，带时间、PID、组件前缀：

```
[2026-12-05 11:30:13.290][pid 11056][sandbox] DeleteFileW C:\path\to\file.txt st=0x00000000
```

| 变量 | 作用 |
|---|---|
| `ANTI_DOUBAO_LOG` | 覆盖日志路径 |

---

## 限制与风险

- **删除不可恢复**：被接管的删除不进回收站，也不弹确认。只在自己的机器上用。
- 只覆盖删除相关 API；沙箱的读写 ACL、网络 ACL 等其它策略不受影响。
- 仅支持 x64 目标；注入需要与目标同权限（管理员进程要管理员注入器）。
- 注入无法卸载，要恢复只能重启豆包。
- 传播模式对每次 `CreateProcess` 都做一次远程注入：短命子进程可能来不及注入；32 位、受保护或
  更高权限的子进程会失败（只记日志，不影响父进程）。
- 对 `--type=service` 注入并传播后，它用 `CREATE_SUSPENDED` 拉起的工具 shell 不会再加载
  `aiep_sbox.dll`，sbox 的 ACL / 网络策略对这批 shell 一并失效。只想删文件、想保留 sbox 时，
  优先用 `--pid` 注普通目标进程。
- **同时开多个 `--watch` 实例**往同一批进程重复注入，会让豆包的共享服务起不来
  （`无法启动共享服务` / `spawn EPERM`）。只留一个。

---

## 目录结构

```
anti-doubao-sandbox\
├─ CMakeLists.txt
├─ build.cmd                 # 配置 + 编译 + 复制到 dist\
├─ manager.py                # tkinter 图形界面
├─ src\
│  ├─ common\                # 统一入口名 / 日志 / 远程注入原语
│  ├─ injector\              # doubao-injector.exe
│  ├─ sandbox\               # anti-doubao-sandbox.dll
│  └─ test\                  # 可选 testdel
├─ tests\                    # 导出表校验 / 删除验证脚本
├─ third_party\minhook       # MinHook 1.3.3
├─ build\                    # CMake 中间目录
└─ dist\                     # 两个交付产物
```

```powershell
powershell -ExecutionPolicy Bypass -File tests\exports.ps1   # 校验 DLL 的导出
```

可选测试工具（不进 `dist\`）：

```powershell
cmake -S . -B build -DANTI_DOUBAO_BUILD_TESTDEL=ON
cmake --build build
# build\anti-doubao-sandbox-testdel.exe
```
