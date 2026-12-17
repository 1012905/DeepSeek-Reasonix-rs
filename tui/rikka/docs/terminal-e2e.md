# 终端协议级 E2E（Windows）

Rust PTY 回归仍是 CI 标准门禁；本文的 Python 套件用 [pywezterm](../reference/pywezterm-main/README.zh.md) 的 WezTerm 引擎 + ConPTY 做协议级验证，不进入产品运行时依赖

## 1. 能验证什么

- 全屏生命周期、alt 屏、鼠标模式、paste 模式、win32 键盘模式、标题
- Shift+Enter、focus、resize
- OSC 52 回调与 native 剪贴板、panic 恢复、光标空闲隐藏
- 退出后 alt/鼠标/键盘/paste/标题是否全部恢复
- 图片能力探测：`--probe-images` 的 DA1、`CSI 16 t` 原始应答与解析结果
- bracketed paste 与 SGR 鼠标：开了 `?9001h` 的宿主（本套件里是侧载的 OpenConsole，Windows Terminal 同）会把标记/报文拆成逐字符 win32 记录，`VtParser` 的 decomposed 重组把它们折叠回 `Paste` / `Mouse` 事件
- 图片探测应答：宿主不认 `CSI c` / `CSI 16 t` / `CSI 14 t` 查询时，应答同样会被拆成逐字符合成记录漏回输入（WezTerm 20240203 的 Win10 ConPTY 实机复现）；重组器按 `CSI ? … c` 与 `CSI … t` 认出应答交给 `ImageProbe`，不产生按键

不验证：

- pywezterm 的 WezTerm 引擎不在 DA1 里声明 Sixel（产品侧按 `WEZTERM_PANE` 直接判为 Sixel），真实图片发射仍需在 Sixel 终端实机复核

- **system conhost 的模式镜像**：`?1049h` / `?1000h` 是给终端的命令，不是要中转的数据，ConPTY 中间那台 headless conhost 只负责执行。侧载的 OpenConsole（1.26）会把 client 的原始 VT 一并镜像给外层（`WriteCharsVT`，`src/host/_stream.cpp`），`is_alt_screen_active()` / `is_mouse_grabbed()` 才看得到；系统 `conhost.exe`（Windows 10 的 `10.0.19041`）没有这条镜像，两个 getter 恒为 false。差异只取决于宿主版本，与产品行为无关，判定用 `env_info()['conpty_active']`
- **system conhost 的 paste 标记**：`CSI 200~ / 201~` 能存活，靠的是输入状态机的兜底「不认识的 CSI 当文本透传」（`StateMachine::_SafeExecute` → `FlushToTerminal` → `InteractDispatch::WriteStringRaw`），随后 `InputBuffer::_writeString` 把每个字符降级成 Vk=Sc=Cs=0 的合成记录，`?9001h` 下再编码为 `CSI 0;0;<uc>;1;0;1_`。所以它不是一条 paste 通道，只是可逆的字节降级：旧宿主把该 CSI 当未知键吃掉，只下发正文（实测 5 个 `Char`，`201~` 不到达，`Paste` 不闭合）。逐字符重组的用例仍由侧载宿主覆盖

## 2. 运行

前置：Python ≥ 3.8、包含 alt-screen 切片修复与 ConPTY paste/mouse 修复的 pywezterm wheel、Rust/MSVC（构建 `terminal-lab`）；侧载 OpenConsole 必须生效——`python -c "import pywezterm; print(pywezterm.env_info()['conpty_active'])"` 为 `True`。回落系统 conhost 时套件不会提示，`fullscreen` / `paste` 会以“看不到模式 / payload 不对”失败，不要当成产品缺陷

```powershell
powershell -File scripts/terminal-e2e.ps1
```

若 `reference/pywezterm-main/target/wheels` 下没有 wheel，先设置 `RIKKA_TUI_PYWEZTERM_WHEEL` 指向已构建的 wheel

或复用已有环境：

```powershell
cargo build -p tui-terminal --bin terminal-lab
python scripts/terminal_e2e.py --lab target/debug/terminal-lab.exe
python scripts/terminal_e2e.py --filter fullscreen --verbose
```

wheel 构建见 pywezterm 的 `python BUILD.py`；本仓 `reference/pywezterm-main` 可直接构建

## 3. 断言方式

- 生命周期与输入事件：搜索 pty 原始字节里的 `LAB_READY`、`LAB_EVENT`、`LAB_RESIZE`、`LAB_CLIPBOARD`、`LAB_DONE`
- 终端状态：`is_alt_screen_active()`、`is_mouse_grabbed()`、`bracketed_paste_enabled()`、`get_keyboard_encoding()`、`get_title()`、`cursor()`、`text()`、`snapshot()`
- 输入：普通键用 `key_down()`；win32 专属键直接写记录（如 `ESC[13;28;13;1;16;1_`），因为 pywezterm 报告 `win32` 但仍按 xterm 编码
- 鼠标用 `mouse()`，paste 用 `send_paste()` 或字面量 `ESC[200~...ESC[201~`
- 失败时 raw 输出写到 `target/terminal-e2e-artifacts/<case>.raw.txt`，不提交

## 4. 覆盖矩阵

| 场景 | 自动 | 手工 |
| --- | --- | --- |
| 全屏 / 清理 | 是 | 实机复核 |
| Shift+Enter、普通键 | 是 | 实机复核 |
| focus、resize | 是 | 否 |
| 剪贴板 OSC52 / native | 是 | 实机复核 |
| panic、光标空闲隐藏 | 是 | 否 |
| paste | 是 | 9001 宿主（Windows Terminal / 侧载 OpenConsole） |
| 鼠标按下/拖拽/释放/滚轮 | 是 | 9001 宿主（Windows Terminal / 侧载 OpenConsole） |
| 图片能力探测 | 是 | Windows Terminal 已复核 Sixel 与 10x20 单元格 |

## 5. 新增用例

在 `scripts/terminal_e2e.py` 里用 `Pair`：`pump()` 读 pty 并回写终端应答，`until()` 等 raw 标记，`send()` 写输入。用例返回 `Pair`；断言失败会保留 raw 输出。不要在用例里阻塞 `read()`，统一走 deadline
