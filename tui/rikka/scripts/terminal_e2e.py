#!/usr/bin/env python3
"""Windows protocol-level E2E for tui-terminal, driven by pywezterm.

This is a developer tool, not a product runtime dependency. It spawns
terminal-lab inside pywezterm's ConPTY + WezTerm VT engine, feeds output back
into the terminal model, and asserts both raw markers and terminal state.

The pywezterm wheel must include the alt-screen slice fix and the ConPTY
paste/mouse input fixes; see reference/pywezterm-main and docs/terminal-e2e.md.
"""

import argparse
import os
import sys
import time

try:
    import pywezterm
except ImportError:
    sys.exit(
        "pywezterm is not installed; set RIKKA_TUI_PYWEZTERM_WHEEL and run scripts/terminal-e2e.ps1"
    )


SHIFT = 2
CTRL = 8

# win32-input-mode records (CSI Vk;Sc;Uc;Kd;Cs;Rc _)
SHIFT_ENTER = b"\x1b[13;28;13;1;16;1_"


class Pair:
    def __init__(self, lab, args):
        self.p = pywezterm.Pty(80, 24)
        self.t = pywezterm.Terminal(80, 24)
        self.raw = b""
        self.clipboard = None
        self.t.set_clipboard_callback(self._on_clipboard)
        self.p.spawn([lab, *args])

    def _on_clipboard(self, selection, data):
        self.clipboard = (selection, data)

    def pump(self, seconds=0.1):
        deadline = time.time() + seconds
        while time.time() < deadline:
            chunk = self.p.read(4096, timeout=0.05)
            if not chunk:
                continue
            self.raw += chunk
            self.t.feed(chunk)
            response = self.t.drain_written()
            if response:
                self.p.write(response)

    def until(self, needle, count=1, seconds=8):
        deadline = time.time() + seconds
        while time.time() < deadline:
            if self.raw.count(needle) >= count:
                return True
            self.pump(0.1)
        return self.raw.count(needle) >= count

    def until_state(self, predicate, seconds=8):
        deadline = time.time() + seconds
        while time.time() < deadline:
            if predicate():
                return True
            self.pump(0.1)
        return predicate()

    def count(self, needle):
        return self.raw.count(needle)

    def lines(self, needle):
        text = self.raw.decode("utf-8", "replace").replace("\r\n", "\n").replace("\r", "\n")
        return [line.strip() for line in text.splitlines() if needle in line]

    def send(self, data):
        self.p.write(data)

    def wait_exit(self, seconds=8):
        deadline = time.time() + seconds
        while time.time() < deadline:
            code = self.p.try_wait()
            if code is not None:
                return code
            time.sleep(0.05)
        return None

    def close(self):
        self.p.close()


class Suite:
    def __init__(self, lab, verbose=False):
        self.lab = lab
        self.verbose = verbose
        self.results = []
        self.current = None

    def check(self, condition, message):
        if condition:
            if self.verbose:
                print(f"    ok: {message}")
            return None
        raise AssertionError(message)

    def run(self, name, function, skip=None):
        if skip:
            self.results.append((name, "SKIP", skip))
            print(f"SKIP {name}: {skip}")
            return
        self.current = None
        try:
            function(self)
            self.results.append((name, "PASS", ""))
            print(f"PASS {name}")
        except Exception as error:
            self.results.append((name, "FAIL", str(error)))
            print(f"FAIL {name}: {error}")
            if self.current is not None:
                self.dump(name, self.current)
        finally:
            if self.current is not None:
                self.current.close()
                self.current = None

    def dump(self, name, pair):
        directory = os.path.join("target", "terminal-e2e-artifacts")
        os.makedirs(directory, exist_ok=True)
        path = os.path.join(directory, f"{name}.raw.txt")
        with open(path, "wb") as handle:
            handle.write(pair.raw)
        print(f"    raw output: {path}")

    def emit(self):
        failed = sum(1 for _, status, _ in self.results if status == "FAIL")
        skipped = sum(1 for _, status, _ in self.results if status == "SKIP")
        print(f"\n{len(self.results) - failed - skipped} passed, {failed} failed, {skipped} skipped")
        return failed == 0


def fullscreen_lifecycle(suite):
    pair = Pair(suite.lab, ["--script"])
    suite.current = pair
    suite.check(pair.until(b"LAB_READY"), "lab did not start")
    suite.check(pair.t.is_alt_screen_active(), "fullscreen did not enter alt screen")
    suite.check(pair.t.is_mouse_grabbed(), "mouse tracking is not enabled")
    suite.check(pair.t.bracketed_paste_enabled(), "bracketed paste is not enabled")
    suite.check(pair.t.get_keyboard_encoding() == "win32", "win32 input mode is not tracked")
    # marker() 会把 LAB_READY 写进窗口标题并滚动输出，品牌行从 raw 里认
    suite.check(b"Agent TUI" in pair.raw, "brand line is missing")
    suite.check(
        b"size" in pair.raw and b"80x24" in pair.raw and b"last event" in pair.raw,
        "screen text is missing",
    )
    suite.check(len(pair.t.snapshot()) == 24, "screen snapshot has the wrong height")

    base = pair.count(b"LAB_EVENT")
    pair.send(SHIFT_ENTER)
    suite.check(pair.until(b"LAB_EVENT", base + 1), "shift+enter was not delivered")
    suite.check("shift: true" in pair.lines("LAB_EVENT")[-1], "shift modifier was lost")

    base = pair.count(b"LAB_EVENT")
    pair.send(b"\x1b[I")
    suite.check(pair.until(b"LAB_EVENT", base + 1), "focus event was not delivered")
    suite.check("Focus(true)" in pair.lines("LAB_EVENT")[-1], "focus event has the wrong shape")

    base = pair.count(b"LAB_RESIZE")
    pair.p.resize(100, 30)
    pair.t.resize(100, 30)
    suite.check(pair.until(b"LAB_RESIZE", base + 1), "resize event was not delivered")
    suite.check("width: 100" in pair.lines("LAB_RESIZE")[-1], "resize width was not updated")

    pair.send(pair.t.key_down("q", 0))
    suite.check(pair.until(b"LAB_DONE"), "lab did not exit")
    pair.pump(0.3)
    suite.check(not pair.t.is_alt_screen_active(), "alt screen was not restored")
    suite.check(not pair.t.is_mouse_grabbed(), "mouse tracking was not disabled")
    suite.check(not pair.t.bracketed_paste_enabled(), "bracketed paste was not disabled")
    suite.check(pair.t.get_keyboard_encoding() == "xterm", "win32 input mode was not disabled")
    suite.check(b"]0;\x07" in pair.raw, "title was not cleared")
    suite.check(pair.p.try_wait() == 0, "lab exited non-zero")
    return pair


def clipboard(suite):
    pair = Pair(suite.lab, ["--script"])
    suite.current = pair
    suite.check(pair.until(b"LAB_READY"), "lab did not start")
    base = pair.count(b"LAB_CLIPBOARD")
    pair.send(pair.t.key_down("c", CTRL))
    suite.check(pair.until(b"LAB_CLIPBOARD", base + 1), "Ctrl+C did not copy")
    line = pair.lines("LAB_CLIPBOARD")[-1]
    suite.check("Native" in line or "Osc52" in line, "clipboard path was not reported")
    suite.check(pair.clipboard is not None, "OSC 52 callback was not invoked")
    suite.check(
        pair.clipboard[1] and "terminal-lab frame" in pair.clipboard[1],
        "OSC 52 payload is wrong",
    )
    deadline = time.time() + 3
    while time.time() < deadline:
        try:
            if "terminal-lab frame" in pywezterm.clipboard_read():
                break
        except Exception:
            break
        time.sleep(0.1)
    pair.send(pair.t.key_down("q", 0))
    suite.check(pair.until(b"LAB_DONE"), "lab did not exit")
    suite.check(pair.p.try_wait() == 0, "lab exited non-zero")
    return pair


def cursor_idle(suite):
    pair = Pair(suite.lab, [])
    suite.current = pair
    suite.check(
        pair.until_state(lambda: pair.t.is_alt_screen_active() and bool(pair.t.get_title())),
        "interactive lab did not start",
    )
    pair.send(pair.t.key_down("a", 0))
    pair.pump(0.3)
    suite.check(pair.t.cursor()[2], "cursor is not visible after input")
    pair.pump(1.0)
    suite.check(not pair.t.cursor()[2], "cursor was not hidden after idle")
    pair.send(pair.t.key_down("q", 0))
    suite.check(pair.until_state(lambda: pair.p.try_wait() is not None), "interactive lab did not exit")
    suite.check(pair.p.try_wait() == 0, "interactive lab exited non-zero")
    return pair


def panic_restore(suite):
    pair = Pair(suite.lab, ["--script", "--panic"])
    suite.current = pair
    suite.check(pair.until(b"LAB_PANIC"), "lab did not reach panic")
    suite.check(pair.wait_exit() is not None, "panicking lab did not exit")
    pair.pump(0.5)
    suite.check(not pair.t.is_alt_screen_active(), "panic did not leave alt screen")
    suite.check(not pair.t.is_mouse_grabbed(), "panic did not disable mouse")
    suite.check(not pair.t.bracketed_paste_enabled(), "panic did not disable paste")
    suite.check(pair.t.get_keyboard_encoding() == "xterm", "panic did not disable win32 input")
    suite.check(pair.t.get_title() == "", "panic did not clear title")
    return pair


def paste(suite):
    pair = Pair(suite.lab, ["--script"])
    suite.current = pair
    suite.check(pair.until(b"LAB_READY"), "lab did not start")
    # 清洗后的载荷必须保留换行：字面 CRLF 与控制台编码的 Enter 记录都归一成 \n
    base = pair.count(b"LAB_PASTE")
    pair.send(b"\x1b[200~hello\r\nworld\x1b[201~")
    suite.check(pair.until(b"LAB_PASTE", base + 1), "literal paste was not delivered")
    line = pair.lines("LAB_PASTE")[-1]
    suite.check('"hello\\nworld"' in line, f"literal paste payload is wrong: {line}")

    base = pair.count(b"LAB_PASTE")
    pair.t.send_paste("hello\r\nworld")
    pair.send(pair.t.drain_written())
    suite.check(pair.until(b"LAB_PASTE", base + 1), "send_paste was not delivered")
    line = pair.lines("LAB_PASTE")[-1]
    suite.check('"hello\\nworld"' in line, f"send_paste payload is wrong: {line}")
    suite.check(pair.p.try_wait() is None, "paste was treated as exit keys")

    pair.send(pair.t.key_down("q", 0))
    suite.check(pair.until(b"LAB_DONE"), "lab did not exit")
    suite.check(pair.p.try_wait() == 0, "lab exited non-zero")
    return pair


def mouse(suite):
    pair = Pair(suite.lab, ["--script"])
    suite.current = pair
    suite.check(pair.until(b"LAB_READY"), "lab did not start")
    suite.check(pair.t.is_mouse_grabbed(), "mouse tracking is not enabled")
    base = pair.count(b"LAB_EVENT")
    for kind, button in [("press", "left"), ("move", "left"), ("release", "left"), ("press", "wheel_up")]:
        data = pair.t.mouse(10, 5, kind=kind, button=button)
        suite.check(bool(data), f"mouse {kind}/{button} produced no bytes")
        pair.send(data)
        time.sleep(0.03)
    suite.check(pair.until(b"LAB_EVENT", base + 4), "mouse events were not delivered")
    lines = " ".join(pair.lines("LAB_EVENT")[-4:])
    for expected in ["Down(Left)", "Drag(Left)", "Up(Left)", "ScrollUp"]:
        suite.check(expected in lines, f"missing mouse event {expected}")
    suite.check("x: 10" in lines and "y: 5" in lines, "mouse coordinates are wrong")
    suite.check(pair.p.try_wait() is None, "mouse report was treated as exit keys")

    pair.send(pair.t.key_down("q", 0))
    suite.check(pair.until(b"LAB_DONE"), "lab did not exit")
    suite.check(pair.p.try_wait() == 0, "lab exited non-zero")
    return pair


def image_probe(suite):
    pair = Pair(suite.lab, ["--probe-images"])
    suite.current = pair
    suite.check(pair.until(b"PROBE_SUPPORT"), "image probe did not finish")
    text = pair.raw.decode("utf-8", "replace")
    suite.check("PROBE_RAW" in text, "image probe did not print raw responses")
    suite.check("ImageSupport" in text, "image probe did not print parsed support")
    suite.check(pair.wait_exit() == 0, "image probe exited non-zero")
    return pair


def main():
    parser = argparse.ArgumentParser(description="tui-terminal Windows protocol E2E")
    parser.add_argument("--lab", default=os.path.join("target", "debug", "terminal-lab.exe"))
    parser.add_argument("--filter", default="")
    parser.add_argument("--verbose", action="store_true")
    options = parser.parse_args()
    lab = os.path.abspath(options.lab)
    if not os.path.exists(lab):
        sys.exit(f"terminal-lab not found at {lab}; run cargo build -p tui-terminal --bin terminal-lab")

    suite = Suite(lab, options.verbose)
    cases = [
        ("fullscreen_lifecycle", fullscreen_lifecycle, None),
        ("clipboard", clipboard, None),
        ("cursor_idle", cursor_idle, None),
        ("panic_restore", panic_restore, None),
        ("paste", paste, None),
        ("mouse", mouse, None),
        ("image_probe", image_probe, None),
    ]
    for name, function, skip in cases:
        if options.filter and options.filter not in name:
            continue
        suite.run(name, function, skip)
    return 0 if suite.emit() else 1


if __name__ == "__main__":
    raise SystemExit(main())
