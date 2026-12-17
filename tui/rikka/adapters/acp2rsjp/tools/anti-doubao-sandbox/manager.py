#!/usr/bin/env python3
"""
anti-doubao-sandbox manager —— 一个很薄的 tkinter 前端。

组件识别顺序：当前目录、当前目录\\build、当前目录\\dist、
脚本目录及其 build / dist。只有 doubao-injector.exe + 沙箱 DLL 都在同一个目录里
才算找到；有多个时取 injector 修改时间最新的那个。

用法：
    python manager.py
用 py 启动器更稳：py manager.py（避开豆包 CLI 自带的运行时）
"""
import os
import queue
import subprocess
import sys
import threading
from pathlib import Path

try:
    import tkinter as tk
    from tkinter import messagebox, ttk
except Exception as exc:  # tkinter 缺失或 Tcl 资源损坏
    print("tkinter 不可用：%s" % exc)
    print("请用 python.org 安装的 Python 运行，例如：py manager.py")
    sys.exit(1)

APP_TITLE = "anti-doubao-sandbox manager"
EXE_NAME = "doubao-injector.exe"
DLL_SANDBOX = "anti-doubao-sandbox.dll"
COMPONENTS = (EXE_NAME, DLL_SANDBOX)


def candidate_dirs():
    """当前目录 / build / dist，以及脚本所在目录的同名位置。"""
    dirs = []
    seen = set()

    def add(path):
        try:
            resolved = Path(path).resolve()
        except OSError:
            return
        if resolved in seen:
            return
        seen.add(resolved)
        dirs.append(resolved)

    for base in (Path.cwd(), Path(__file__).resolve().parent):
        add(base)
        add(base / "build")
        add(base / "dist")

    return dirs


def find_bundle():
    """返回两个组件齐全、injector 最新的目录；找不到返回 None。"""
    bundles = []
    for directory in candidate_dirs():
        if all((directory / name).is_file() for name in COMPONENTS):
            bundles.append(directory)

    if not bundles:
        return None

    return max(bundles, key=lambda d: (d / EXE_NAME).stat().st_mtime)


def open_path(path):
    try:
        os.startfile(str(path))
    except OSError as exc:
        messagebox.showerror(APP_TITLE, "打开失败：%s" % exc)


class Manager(tk.Tk):
    def __init__(self):
        super().__init__()
        self.title(APP_TITLE)
        self.geometry("820x560")
        self.minsize(720, 480)

        self.bundle = None
        self.proc = None
        self.busy = False
        self.queue = queue.Queue()
        self.action_buttons = []

        self._build_ui()
        self.protocol("WM_DELETE_WINDOW", self._on_close)
        self.rescan()
        self._poll_queue()
        self.after(250, self._auto_list)

    # ------------------------------------------------------------------
    #  UI
    # ------------------------------------------------------------------
    def _build_ui(self):
        self.columnconfigure(0, weight=1)
        self.rowconfigure(2, weight=1)

        header = ttk.Frame(self, padding=(12, 10, 12, 4))
        header.grid(row=0, column=0, sticky="ew")
        header.columnconfigure(0, weight=1)

        self.dir_var = tk.StringVar(value="正在查找组件…")
        ttk.Label(header, textvariable=self.dir_var,
                  font=("Microsoft YaHei UI", 10, "bold")) \
            .grid(row=0, column=0, sticky="w")
        ttk.Button(header, text="重新扫描", command=self.rescan, width=10) \
            .grid(row=0, column=1, sticky="e")

        self.hint_var = tk.StringVar(
            value="注入器只接收显式 DLL；这里的按钮会自动传沙箱 DLL。"
        )
        ttk.Label(header, textvariable=self.hint_var, foreground="#666666") \
            .grid(row=1, column=0, columnspan=2, sticky="w", pady=(4, 0))

        actions = ttk.LabelFrame(self, text="操作", padding=(12, 8, 12, 10))
        actions.grid(row=1, column=0, sticky="ew", padx=12, pady=(4, 6))
        for col in range(2):
            actions.columnconfigure(col, weight=1)

        self.btn_list = ttk.Button(actions, text="列出豆包进程",
                                   command=lambda: self.run_async(["--list"]))
        self.btn_list.grid(row=0, column=0, sticky="ew", padx=3)

        self.btn_sandbox = ttk.Button(actions, text="沙箱删除绕过",
                                      command=self.run_sandbox)
        self.btn_sandbox.grid(row=0, column=1, sticky="ew", padx=3)

        self.propagate_var = tk.BooleanVar(value=True)
        ttk.Checkbutton(actions, text="沙箱传播到子进程（--propagate）",
                        variable=self.propagate_var) \
            .grid(row=1, column=0, columnspan=2, sticky="w", pady=(8, 0))

        pid_box = ttk.Frame(actions)
        pid_box.grid(row=1, column=1, sticky="e", pady=(8, 0))
        ttk.Label(pid_box, text="PID").pack(side="left")
        self.pid_var = tk.StringVar()
        ttk.Entry(pid_box, textvariable=self.pid_var, width=10) \
            .pack(side="left", padx=(6, 6))
        self.btn_pid = ttk.Button(pid_box, text="按 PID 注入沙箱", command=self.run_pid)
        self.btn_pid.pack(side="left")

        self.action_buttons = [self.btn_list, self.btn_sandbox, self.btn_pid]

        output = ttk.LabelFrame(self, text="输出", padding=(8, 6, 8, 8))
        output.grid(row=2, column=0, sticky="nsew", padx=12, pady=(0, 6))
        output.columnconfigure(0, weight=1)
        output.rowconfigure(0, weight=1)

        self.text = tk.Text(output, wrap="word", height=14, state="disabled",
                            bg="#111111", fg="#d8d8d8", insertbackground="#d8d8d8",
                            font=("Consolas", 10), relief="flat")
        self.text.grid(row=0, column=0, sticky="nsew")
        scroll = ttk.Scrollbar(output, orient="vertical", command=self.text.yview)
        scroll.grid(row=0, column=1, sticky="ns")
        self.text.configure(yscrollcommand=scroll.set)
        self.text.tag_configure("error", foreground="#ff8080")
        self.text.tag_configure("cmd", foreground="#7ec8ff")

        footer = ttk.Frame(self, padding=(12, 0, 12, 10))
        footer.grid(row=3, column=0, sticky="ew")
        footer.columnconfigure(0, weight=1)

        self.status_var = tk.StringVar(value="就绪")
        ttk.Label(footer, textvariable=self.status_var, foreground="#444444") \
            .grid(row=0, column=0, sticky="w")

        ttk.Button(footer, text="打开日志", command=self.open_log) \
            .grid(row=0, column=1, padx=3)
        ttk.Button(footer, text="打开组件目录", command=self.open_bundle) \
            .grid(row=0, column=2, padx=3)
        ttk.Button(footer, text="清空输出", command=self.clear_output) \
            .grid(row=0, column=3, padx=3)

    # ------------------------------------------------------------------
    #  组件识别
    # ------------------------------------------------------------------
    def rescan(self):
        if self.busy:
            return
        self.bundle = find_bundle()
        if self.bundle:
            self.dir_var.set("组件目录：%s" % self.bundle)
            self.hint_var.set(
                "组件齐全。注入器只收显式 DLL，按钮会自动传具体路径。")
            self._set_actions(True)
            self._append("使用组件目录：%s" % self.bundle)
        else:
            self.dir_var.set("没找到完整组件（需要 %s + 沙箱 DLL）" % EXE_NAME)
            self.hint_var.set("把两个文件放到当前目录、build\\ 或 dist\\，然后点“重新扫描”。")
            self._set_actions(False)
            self._append("未找到完整组件；请先运行 build.cmd，或把两个产物放到当前目录。",
                         "error")

    def _set_actions(self, enabled):
        state = "normal" if enabled else "disabled"
        for button in self.action_buttons:
            button.configure(state=state)

    def _set_busy(self, busy):
        self.busy = busy
        if busy:
            for button in self.action_buttons:
                button.configure(state="disabled")
        else:
            self._set_actions(self.bundle is not None)

    # ------------------------------------------------------------------
    #  执行
    # ------------------------------------------------------------------
    def _exe(self):
        return self.bundle / EXE_NAME

    def _prop_args(self):
        """勾选传播时同时带 --force：已加载的沙箱 DLL 也能补装 CreateProcess 钩子。"""
        if self.propagate_var.get():
            return ["--propagate", "--force"]
        return []

    def run_sandbox(self):
        args = [str(self.bundle / DLL_SANDBOX), "--auto"] + self._prop_args()
        self.run_async(args)

    def run_pid(self):
        text = self.pid_var.get().strip()
        if not text.isdigit() or int(text) <= 0:
            messagebox.showwarning(APP_TITLE, "PID 必须是正整数")
            return
        args = [str(self.bundle / DLL_SANDBOX), "--pid", text] + self._prop_args()
        self.run_async(args)

    def run_async(self, args):
        if self.busy:
            return
        if not self.bundle:
            messagebox.showwarning(APP_TITLE, "还没有找到完整组件")
            return

        cmd = [str(self._exe())] + args
        self._set_busy(True)
        self.status_var.set("运行中…")
        self._append("$ " + subprocess.list2cmdline(cmd), "cmd")

        thread = threading.Thread(target=self._worker, args=(cmd,), daemon=True)
        thread.start()

    def _worker(self, cmd):
        try:
            proc = subprocess.Popen(
                cmd,
                cwd=str(self.bundle),
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                encoding="utf-8",
                errors="replace",
                bufsize=1,
                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            )
            self.proc = proc
            for line in proc.stdout:
                self.queue.put(("line", line.rstrip("\r\n")))
            code = proc.wait()
            self.queue.put(("done", code))
        except Exception as exc:
            self.queue.put(("line", "启动失败：%s" % exc))
            self.queue.put(("done", 127))

    def _poll_queue(self):
        try:
            while True:
                item = self.queue.get_nowait()
                if item[0] == "line":
                    self._append(item[1])
                elif item[0] == "done":
                    self._finish(item[1])
        except queue.Empty:
            pass
        self.after(80, self._poll_queue)

    def _finish(self, code):
        self.proc = None
        self._set_busy(False)
        if code == 0:
            self.status_var.set("完成")
            self._append("—— 完成（退出码 0）")
        else:
            self.status_var.set("失败，退出码 %s" % code)
            self._append("—— 失败（退出码 %s）" % code, "error")

    # ------------------------------------------------------------------
    #  小工具
    # ------------------------------------------------------------------
    def _append(self, line, tag=None):
        self.text.configure(state="normal")
        if tag:
            self.text.insert("end", line + "\n", tag)
        else:
            self.text.insert("end", line + "\n")
        self.text.see("end")
        self.text.configure(state="disabled")

    def clear_output(self):
        self.text.configure(state="normal")
        self.text.delete("1.0", "end")
        self.text.configure(state="disabled")

    def open_log(self):
        temp = os.environ.get("TEMP") or os.environ.get("TMP")
        log = Path(temp) / "anti-doubao.log" if temp else None
        if log and log.is_file():
            open_path(log)
        else:
            messagebox.showinfo(APP_TITLE, "还没有日志：%s" % (log or "%TEMP%\\anti-doubao.log"))

    def open_bundle(self):
        if self.bundle:
            open_path(self.bundle)
        else:
            messagebox.showinfo(APP_TITLE, "还没有找到组件目录")

    def _auto_list(self):
        if self.bundle and not self.busy:
            self.run_async(["--list"])

    def _on_close(self):
        if self.proc and self.proc.poll() is None:
            try:
                self.proc.terminate()
            except OSError:
                pass
        self.destroy()


def main():
    if sys.platform == "win32":
        try:
            import ctypes
            ctypes.windll.shcore.SetProcessDpiAwareness(1)
        except Exception:
            pass

    try:
        app = Manager()
    except tk.TclError as exc:
        print("Tk 初始化失败：%s" % exc)
        print("请改用能正常加载 Tcl 的 Python，例如：py manager.py")
        return 1

    app.mainloop()
    return 0


if __name__ == "__main__":
    sys.exit(main())
