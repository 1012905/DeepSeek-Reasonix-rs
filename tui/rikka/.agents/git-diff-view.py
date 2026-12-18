#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""生成 Git 仓库任意两个状态之间的可视化 diff（HTML，简洁浅色风格）

from/to 两端可以是 worktree（工作区）、index（暂存区）或任意 rev
（HEAD、分支名、提交哈希、HEAD~3 等），方向为从 from 变到 to：
from 有而 to 没有的行显示为删除，反之显示为新增。

未跟踪文件默认纳入：worktree 在 to 侧时显示为新增，在 from 侧时显示为删除，
--no-untracked 可关闭。安装 Pygments 后自动做语法高亮，--no-highlight 关闭。

用法:
    python git-diff-view.py <仓库> <from> <to>
    python git-diff-view.py . index worktree            # 未暂存的改动
    python git-diff-view.py . HEAD index                # 已暂存的改动
    python git-diff-view.py D:/code/foo HEAD~3 HEAD --open
"""

from __future__ import annotations

import argparse
import difflib
import re
import subprocess
import sys
import webbrowser
from collections import Counter
from dataclasses import dataclass, field
from html import escape
from pathlib import Path

try:
    from pygments import highlight as pyg_highlight
    from pygments.formatters.html import HtmlFormatter
    from pygments.lexers import guess_lexer_for_filename
    from pygments.util import ClassNotFound
    HAS_PYGMENTS = True
except ImportError:
    HAS_PYGMENTS = False

FONT = "ui-sans-serif, -apple-system, 'Segoe UI', 'Microsoft YaHei', sans-serif"
MONO = "ui-monospace, 'Cascadia Mono', Consolas, 'Courier New', monospace"
WORKTREE, INDEX = "worktree", "index"
AUTO_OPEN = 10                    # 默认展开前 N 个文件，其余折叠
HIGHLIGHT_LIMIT = 3000            # 单文件 diff 行数上限，超过则跳过语法高亮
MAX_WORD_DIFF = 1000              # 超过该字符数的行不做词级对比，整行标红/绿
MAX_UNTRACKED_BYTES = 512 * 1024  # 未跟踪文件大小上限，超过按占位说明展示

STATUS_LABEL = {"add": "新增", "del": "删除", "mod": "修改",
                "rename": "重命名", "copy": "复制", "mode": "权限", "bin": "二进制"}

CSS = """
body{margin:0;padding:24px 16px;background:#f3f4f6;font-family:__FONT__;color:#111827}
.page{max-width:1100px;margin:0 auto;background:#fff;border-radius:12px;
      box-shadow:0 1px 3px rgba(17,24,39,.12);padding:28px 32px}
h1{margin:0 0 6px;font-size:22px;font-weight:700}
.meta{margin:0 0 18px;font-size:13px;color:#6b7280}
.meta .p{color:#1a7f37;font-weight:600}
.meta .m{color:#cf222e;font-weight:600}
.tocbar{display:flex;gap:8px;margin:0 0 10px}
.tocbar button{font-size:12px;color:#374151;background:#f9fafb;border:1px solid #d1d5db;
               border-radius:6px;padding:3px 12px;cursor:pointer}
.tocbar button:hover{background:#f3f4f6}
ol.toc{list-style:none;margin:0 0 22px;padding:0;border:1px solid #e5e7eb;border-radius:8px;overflow:hidden}
ol.toc li+li{border-top:1px solid #f3f4f6}
ol.toc a{display:flex;align-items:center;gap:8px;padding:7px 12px;font-size:13px;color:#374151;text-decoration:none}
ol.toc a:hover{background:#f9fafb}
.path{font-family:__MONO__;font-size:12.5px;word-break:break-all}
.stat{margin-left:auto;white-space:nowrap;font-family:__MONO__;font-size:12px}
.stat .p{color:#1a7f37}
.stat .m{color:#cf222e}
.dstat{display:inline-flex;gap:2px;flex:none}
.dstat i{width:8px;height:8px;border-radius:2px;background:#e5e7eb}
.dstat i.g{background:#2da44e}
.dstat i.r{background:#cf222e}
details.file{border:1px solid #e5e7eb;border-radius:8px;margin:0 0 12px;overflow:hidden;background:#fff}
details.file>summary{display:flex;align-items:center;gap:10px;padding:9px 12px;background:#f9fafb;
                     cursor:pointer;list-style:none;font-size:13px;flex-wrap:wrap}
details.file>summary::-webkit-details-marker{display:none}
details.file>summary:hover{background:#f1f3f5}
details.file>summary .dstat{margin-left:auto}
.arrow{color:#9ca3af;font-size:9px;transition:transform .15s;flex:none}
details[open]>summary .arrow{transform:rotate(90deg)}
.fpath{font-family:__MONO__;font-size:12.5px;word-break:break-all}
.arrow2{color:#9ca3af}
.badge{flex:none;font-size:11px;line-height:1;padding:3px 8px;border-radius:999px}
.badge.add{background:#dcfce7;color:#166534}
.badge.del{background:#fee2e2;color:#991b1b}
.badge.mod{background:#dbeafe;color:#1e40af}
.badge.rename{background:#fef3c7;color:#92400e}
.badge.copy{background:#fef3c7;color:#92400e}
.badge.mode{background:#f3f4f6;color:#4b5563}
.badge.bin{background:#f3f4f6;color:#4b5563}
.badge.untracked{background:#fff;border:1px dashed #d1d5db;color:#6b7280}
.counts{flex:none;font-family:__MONO__;font-size:12px;color:#9ca3af;margin-left:2px}
table.code{width:100%;border-collapse:collapse;font-family:__MONO__;font-size:12.5px;line-height:20px}
table.code td{vertical-align:top;padding:0 10px}
td.no{width:1%;min-width:44px;text-align:right;color:#9ca3af;user-select:none;white-space:nowrap}
td.txt{white-space:pre-wrap;overflow-wrap:anywhere;tab-size:4}
tr.add td{background:#e6ffec}
tr.del td{background:#ffebe9}
.w-add{background:#abf2bc;border-radius:3px}
.w-del{background:#ffa198;border-radius:3px}
tr.hunk td{background:#eef4ff;color:#57606a;font-size:12px;padding:5px 10px;
           border-top:1px solid #e5e7eb;border-bottom:1px solid #e5e7eb}
tr.meta td.txt{color:#9ca3af;font-style:italic}
.note{margin:14px 12px;font-size:13px;color:#6b7280}
.empty{padding:48px 0;text-align:center;color:#6b7280;font-size:14px}
""".replace("__FONT__", FONT).replace("__MONO__", MONO)

JS = (
    "function expandAll(open){document.querySelectorAll('details.file')"
    ".forEach(function(d){d.open=open});}\n"
    "document.querySelectorAll('.toc a').forEach(function(a){"
    "a.addEventListener('click',function(){"
    "var t=document.getElementById(a.getAttribute('href').slice(1));"
    "if(t){t.open=true;}});});"
)


def fail(msg: str, code: int = 1) -> None:
    print(f"错误: {msg}", file=sys.stderr)
    raise SystemExit(code)


def run_git(repo: Path, *args: str) -> str:
    try:
        proc = subprocess.run(
            ["git", "-C", str(repo), "-c", "core.quotepath=false", *args],
            capture_output=True, text=True, encoding="utf-8", errors="replace",
        )
    except FileNotFoundError:
        fail("未找到 git，可执行文件不在 PATH 中")
    if proc.returncode != 0:
        fail(f"git {' '.join(args)} 失败\n{proc.stderr.strip()}")
    return proc.stdout


def is_git_repo(repo: Path) -> bool:
    try:
        return subprocess.run(
            ["git", "-C", str(repo), "rev-parse", "--git-dir"],
            capture_output=True,
        ).returncode == 0
    except FileNotFoundError:
        fail("未找到 git，可执行文件不在 PATH 中")


def unquote_path(p: str) -> str:
    """还原 git 对含特殊字符路径的 C 风格引号（含八进制转义）。"""
    if len(p) >= 2 and p[0] == '"' and p[-1] == '"':
        body = p[1:-1]
        out = bytearray()
        i = 0
        simple = {"n": 10, "t": 9, "r": 13, "\\": 92, '"': 34}
        while i < len(body):
            c = body[i]
            if c == "\\" and i + 1 < len(body):
                nxt = body[i + 1]
                if nxt in simple:
                    out.append(simple[nxt])
                    i += 2
                    continue
                m = re.match(r"[0-7]{3}", body[i + 1:i + 4])
                if m:
                    out.append(int(m.group(), 8))
                    i += 4
                    continue
            out.extend(c.encode("utf-8"))
            i += 1
        return out.decode("utf-8", "replace")
    return p


def strip_prefix(p: str) -> str:
    return p[2:] if p.startswith(("a/", "b/")) else p


@dataclass
class Hunk:
    raw: str = ""
    old_start: int = 0
    old_count: int = 0
    new_start: int = 0
    new_count: int = 0
    lines: list[tuple[str, str]] = field(default_factory=list)


@dataclass
class FileDiff:
    old_path: str | None = None
    new_path: str | None = None
    status: str = "mod"
    is_new: bool = False
    is_deleted: bool = False
    is_copy: bool = False
    old_mode: str | None = None
    new_mode: str | None = None
    similarity: int | None = None
    binary: bool = False
    note: str | None = None
    untracked: bool = False
    hunks: list[Hunk] = field(default_factory=list)
    adds: int = 0
    dels: int = 0

    @property
    def display_path(self) -> str:
        if self.old_path and self.new_path and self.old_path != self.new_path:
            return f"{self.old_path} → {self.new_path}"
        return self.new_path or self.old_path or ""

    @property
    def sort_path(self) -> str:
        return self.new_path or self.old_path or ""


RE_HUNK = re.compile(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@(.*)$")
RE_DG_QUOTED = re.compile(r'^diff --git "a/(.*)" "b/(.*)"$')
RE_DG_PLAIN = re.compile(r"^diff --git a/(.*) b/(.*)$")


def parse_diff(text: str) -> list[FileDiff]:
    """解析 git diff 的 unified 输出为文件列表。"""
    files: list[FileDiff] = []
    lines = text.splitlines()
    i, n = 0, len(lines)
    while i < n:
        if not lines[i].startswith("diff --git "):
            i += 1
            continue
        cur = FileDiff()
        m = RE_DG_QUOTED.match(lines[i]) or RE_DG_PLAIN.match(lines[i])
        if m:
            cur.old_path = unquote_path(strip_prefix(m.group(1)))
            cur.new_path = unquote_path(strip_prefix(m.group(2)))
        i += 1
        # 头部区：到第一个 @@ 或下一个 diff --git 为止
        while i < n and not lines[i].startswith("@@") and not lines[i].startswith("diff --git "):
            h = lines[i]
            if h == "GIT binary patch" or h.startswith("Binary files "):
                cur.binary = True
            elif h.startswith("old mode "):
                cur.old_mode = h[9:].strip()
            elif h.startswith("new mode "):
                cur.new_mode = h[9:].strip()
            elif h.startswith("new file mode "):
                cur.new_mode = h[14:].strip()
                cur.is_new = True
            elif h.startswith("deleted file mode "):
                cur.old_mode = h[18:].strip()
                cur.is_deleted = True
            elif h.startswith("similarity index "):
                try:
                    cur.similarity = int(h[17:].rstrip("% "))
                except ValueError:
                    pass
            elif h.startswith("rename from "):
                cur.old_path = unquote_path(h[12:])
            elif h.startswith("rename to "):
                cur.new_path = unquote_path(h[10:])
            elif h.startswith("copy from "):
                cur.old_path = unquote_path(h[10:])
                cur.is_copy = True
            elif h.startswith("copy to "):
                cur.new_path = unquote_path(h[8:])
                cur.is_copy = True
            elif h.startswith("--- "):
                p = h[4:].split("\t")[0]
                cur.old_path = None if p == "/dev/null" else unquote_path(strip_prefix(p))
            elif h.startswith("+++ "):
                p = h[4:].split("\t")[0]
                cur.new_path = None if p == "/dev/null" else unquote_path(strip_prefix(p))
            i += 1
        # hunk 区
        hunk: Hunk | None = None
        while i < n and not lines[i].startswith("diff --git "):
            l = lines[i]
            if l.startswith("@@"):
                m = RE_HUNK.match(l)
                if m:
                    hunk = Hunk(
                        raw=l,
                        old_start=int(m.group(1)),
                        old_count=int(m.group(2) or 1),
                        new_start=int(m.group(3)),
                        new_count=int(m.group(4) or 1),
                    )
                    cur.hunks.append(hunk)
                else:
                    hunk = None
                i += 1
                continue
            tag = l[:1]
            if hunk is not None:
                if tag == " " or l == "":
                    hunk.lines.append(("ctx", l[1:]))
                elif tag == "+":
                    hunk.lines.append(("add", l[1:]))
                    cur.adds += 1
                elif tag == "-":
                    hunk.lines.append(("del", l[1:]))
                    cur.dels += 1
                elif tag == "\\":
                    hunk.lines.append(("meta", l))
            i += 1
        # 状态判定
        if cur.binary:
            cur.status = "bin"
        elif cur.is_new:
            cur.status = "add"
        elif cur.is_deleted:
            cur.status = "del"
        elif cur.is_copy:
            cur.status = "copy"
        elif cur.old_path and cur.new_path and cur.old_path != cur.new_path:
            cur.status = "rename"
        elif cur.hunks:
            cur.status = "mod"
        elif cur.old_mode and cur.new_mode and cur.old_mode != cur.new_mode:
            cur.status = "mode"
        else:
            cur.status = "mod"
        files.append(cur)
    return files


def load_untracked(repo: Path) -> list[str]:
    out = run_git(repo, "ls-files", "--others", "--exclude-standard", "-z")
    return sorted(p for p in out.split("\0") if p)


def untracked_filediffs(repo: Path, side: str) -> list[FileDiff]:
    """把未跟踪文件合成为纯新增（worktree 在 to 侧）或纯删除（在 from 侧）的文件条目。"""
    out: list[FileDiff] = []
    for p in load_untracked(repo):
        fd = FileDiff(untracked=True)
        f = repo / p
        try:
            size = f.stat().st_size
        except OSError:
            continue
        if size > MAX_UNTRACKED_BYTES:
            fd.status = "bin"
            fd.binary = True
            fd.note = f"文件过大（{size} 字节），未展示内容"
            if side == "to":
                fd.new_path = p
            else:
                fd.old_path = p
            out.append(fd)
            continue
        data = f.read_bytes()
        if b"\0" in data[:8000]:
            fd.status = "bin"
            fd.binary = True
            if side == "to":
                fd.new_path = p
            else:
                fd.old_path = p
            out.append(fd)
            continue
        lns = data.decode("utf-8", "replace").splitlines()
        if side == "to":
            fd.new_path = p
            fd.status = "add"
            fd.adds = len(lns)
            if lns:
                fd.hunks = [Hunk(raw=f"@@ -0,0 +1,{len(lns)} @@", new_start=1,
                                 new_count=len(lns), lines=[("add", l) for l in lns])]
        else:
            fd.old_path = p
            fd.status = "del"
            fd.dels = len(lns)
            if lns:
                fd.hunks = [Hunk(raw=f"@@ -1,{len(lns)} +0,0 @@", old_start=1,
                                 old_count=len(lns), lines=[("del", l) for l in lns])]
        out.append(fd)
    return out


def build_diff_args(src: str, dst: str, ctx: int, ignore_ws: bool) -> list[str]:
    """把 from/to 两端映射成等价的 git diff 命令，方向与请求一致。"""
    base = ["--no-color", "--no-ext-diff", f"-U{ctx}", "-M"]
    if ignore_ws:
        base.append("-w")
    src_rev, dst_rev = src not in (WORKTREE, INDEX), dst not in (WORKTREE, INDEX)
    if src_rev and dst_rev:
        return ["diff", *base, src, dst]
    if src == INDEX and dst == WORKTREE:
        return ["diff", *base]
    if src == WORKTREE and dst == INDEX:
        return ["diff", "-R", *base]
    if src_rev and dst == INDEX:
        return ["diff", "--cached", *base, src]
    if src == INDEX and dst_rev:
        return ["diff", "-R", "--cached", *base, dst]
    if src_rev and dst == WORKTREE:
        return ["diff", *base, src]
    if src == WORKTREE and dst_rev:
        return ["diff", "-R", *base, dst]
    raise AssertionError(f"无法映射的端点组合: {src} -> {dst}")


TOKEN_RE = re.compile(r"\w+|\s+|[^\w\s]")


def word_pairs(old: str, new: str) -> tuple[list[tuple[str, str]], list[tuple[str, str]]]:
    """对配对的删除/新增行做词级对比，返回两行各自的 (类别, 文本) 片段序列。"""
    if len(old) + len(new) > MAX_WORD_DIFF:
        return ([("del", old)], [("add", new)])
    ta, tb = TOKEN_RE.findall(old), TOKEN_RE.findall(new)
    sm = difflib.SequenceMatcher(None, ta, tb, autojunk=False)
    old_parts: list[tuple[str, str]] = []
    new_parts: list[tuple[str, str]] = []
    for tag, i1, i2, j1, j2 in sm.get_opcodes():
        if tag == "equal":
            old_parts.append(("same", "".join(ta[i1:i2])))
            new_parts.append(("same", "".join(tb[j1:j2])))
        elif tag == "delete":
            old_parts.append(("del", "".join(ta[i1:i2])))
        elif tag == "insert":
            new_parts.append(("add", "".join(tb[j1:j2])))
        else:
            old_parts.append(("del", "".join(ta[i1:i2])))
            new_parts.append(("add", "".join(tb[j1:j2])))
    return old_parts, new_parts


def render_parts(parts: list[tuple[str, str]]) -> str:
    out: list[str] = []
    for kind, text in parts:
        if not text:
            continue
        if kind == "same":
            out.append(escape(text))
        elif kind == "del":
            out.append(f'<span class="w-del">{escape(text)}</span>')
        else:
            out.append(f'<span class="w-add">{escape(text)}</span>')
    return "".join(out)


class Highlighter:
    """按文件名猜测语言的语法高亮；Pygments 不可用时退回纯转义。"""

    def __init__(self, path: str | None, enabled: bool):
        self.lexer = None
        self.formatter = None
        if enabled and HAS_PYGMENTS and path:
            try:
                self.lexer = guess_lexer_for_filename(path, "", ensurenl=False)
                self.formatter = HtmlFormatter(nowrap=True)
            except ClassNotFound:
                self.lexer = None
            except Exception:
                self.lexer = None

    def code(self, text: str) -> str:
        if not text:
            return ""
        if self.lexer is not None:
            try:
                return pyg_highlight(text, self.lexer, self.formatter).rstrip("\n")
            except Exception:
                self.lexer = None
        return escape(text)


def diffstat_blocks(adds: int, dels: int) -> str:
    """GitHub 式五格 diffstat：绿/红/灰。"""
    total = adds + dels
    g = r = 0
    if total:
        g = round(adds / total * 5)
        r = round(dels / total * 5)
        if adds and g == 0:
            g = 1
        if dels and r == 0:
            r = 1
        if g + r > 5:
            if g > r:
                g = 5 - r
            else:
                r = 5 - g
    parts = ['<span class="dstat">']
    parts += ['<i class="g"></i>'] * g + ['<i class="r"></i>'] * r + ["<i></i>"] * (5 - g - r)
    parts.append("</span>")
    return "".join(parts)


def badge_html(cls: str, label: str) -> str:
    return f'<span class="badge {cls}">{label}</span>'


def path_html(fd: FileDiff) -> str:
    disp = fd.display_path
    if " → " in disp:
        old, new = disp.split(" → ", 1)
        return (f'<span class="fpath">{escape(old)} <span class="arrow2">→</span> '
                f"{escape(new)}</span>")
    return f'<span class="fpath">{escape(disp)}</span>'


def row(old_no: int | str, new_no: int | str, kind: str, content: str) -> str:
    return (f'<tr class="r {kind}"><td class="no">{old_no if old_no else ""}</td>'
            f'<td class="no">{new_no if new_no else ""}</td>'
            f'<td class="txt">{content}</td></tr>')


def render_rows(fd: FileDiff, hl: Highlighter) -> list[str]:
    rows: list[str] = []
    for h in fd.hunks:
        rows.append(f'<tr class="hunk"><td class="no"></td><td class="no"></td>'
                    f'<td class="txt">{escape(h.raw)}</td></tr>')
        dels = [t for k, t in h.lines if k == "del"]
        adds = [t for k, t in h.lines if k == "add"]
        pairs = [word_pairs(dels[k], adds[k]) for k in range(min(len(dels), len(adds)))]
        old_no, new_no = h.old_start, h.new_start
        d_idx = a_idx = 0
        for kind, text in h.lines:
            if kind == "ctx":
                rows.append(row(old_no, new_no, "ctx", hl.code(text)))
                old_no += 1
                new_no += 1
            elif kind == "meta":
                rows.append('<tr class="r meta"><td class="no"></td><td class="no"></td>'
                            '<td class="txt">⏎ 文件末尾无换行符</td></tr>')
            elif kind == "del":
                content = render_parts(pairs[d_idx][0]) if d_idx < len(pairs) else hl.code(text)
                rows.append(row(old_no, "", "del", content))
                old_no += 1
                d_idx += 1
            else:  # add
                content = render_parts(pairs[a_idx][1]) if a_idx < len(pairs) else hl.code(text)
                rows.append(row("", new_no, "add", content))
                new_no += 1
                a_idx += 1
    return rows


def toc_item(idx: int, fd: FileDiff) -> str:
    badges = badge_html(fd.status, STATUS_LABEL[fd.status])
    if fd.untracked:
        badges += badge_html("untracked", "未跟踪")
    stat = ""
    if fd.adds or fd.dels:
        stat = (f'<span class="stat"><span class="p">+{fd.adds}</span> '
                f'<span class="m">-{fd.dels}</span></span>')
    return (f'<li><a href="#f{idx}">{badges}{path_html(fd)}{stat}'
            f"{diffstat_blocks(fd.adds, fd.dels)}</a></li>")


def file_section(idx: int, fd: FileDiff, hl_on: bool) -> str:
    badges = badge_html(fd.status, STATUS_LABEL[fd.status])
    if fd.untracked:
        badges += badge_html("untracked", "未跟踪")
    bits = []
    if fd.adds:
        bits.append(f"+{fd.adds}")
    if fd.dels:
        bits.append(f"-{fd.dels}")
    counts = f'<span class="counts">{" ".join(bits)}</span>' if bits else ""
    if fd.status == "rename" and fd.similarity is not None:
        counts += f'<span class="counts">相似度 {fd.similarity}%</span>'
    open_attr = " open" if idx < AUTO_OPEN else ""
    if fd.binary:
        note = fd.note or "二进制文件不同"
        inner = f'<p class="note">{escape(note)}</p>'
    elif fd.status == "mode":
        inner = (f'<p class="note">文件权限变更 {escape(fd.old_mode or "")} '
                 f"→ {escape(fd.new_mode or '')}</p>")
    elif not fd.hunks:
        inner = '<p class="note">空文件</p>' if fd.untracked else '<p class="note">内容无差异</p>'
    else:
        rows_n = fd.adds + fd.dels + sum(len(h.lines) for h in fd.hunks)
        hl = Highlighter(fd.new_path or fd.old_path, hl_on and rows_n <= HIGHLIGHT_LIMIT)
        inner = f'<table class="code">{"".join(render_rows(fd, hl))}</table>'
    return (f'<details class="file" id="f{idx}"{open_attr}>'
            f'<summary><span class="arrow">▶</span>{badges}'
            f"{path_html(fd)}{counts}{diffstat_blocks(fd.adds, fd.dels)}</summary>"
            f'<div class="fbody">{inner}</div></details>')


def build_page(*, title: str, src: str, dst: str, files: list[FileDiff],
               notes: list[str], hl_on: bool) -> str:
    adds = sum(fd.adds for fd in files)
    dels = sum(fd.dels for fd in files)
    meta = (f"{escape(src)} → {escape(dst)} · {len(files)} 个文件 · "
            f'<span class="p">+{adds}</span> / <span class="m">-{dels}</span> 行')
    if notes:
        meta += " · " + " · ".join(escape(x) for x in notes)
    if files:
        tocbar = ('<div class="tocbar"><button onclick="expandAll(true)">全部展开</button>'
                  '<button onclick="expandAll(false)">全部折叠</button></div>')
        toc = tocbar + '<ol class="toc">' + "".join(
            toc_item(i, fd) for i, fd in enumerate(files)) + "</ol>"
        body = "".join(file_section(i, fd, hl_on) for i, fd in enumerate(files))
    else:
        toc = ""
        body = '<div class="empty">两个状态之间没有差异</div>'
    return f"""<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{escape(title)} · {escape(src)} → {escape(dst)}</title>
<style>{CSS}</style>
</head>
<body>
<main class="page">
<header>
<h1>{escape(title)} 差异对比</h1>
<p class="meta">{meta}</p>
</header>
{toc}
{body}
</main>
<script>{JS}</script>
</body>
</html>
"""


def safe_name(s: str) -> str:
    s = re.sub(r"[^0-9A-Za-z._-]+", "-", s).strip("-")
    return s or "rev"


def main() -> None:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    if hasattr(sys.stderr, "reconfigure"):
        sys.stderr.reconfigure(encoding="utf-8", errors="replace")

    ap = argparse.ArgumentParser(
        description="生成 Git 仓库任意两个状态（worktree / index / rev）之间的可视化 diff HTML",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="示例:\n"
               "  python git-diff-view.py . index worktree          # 未暂存的改动\n"
               "  python git-diff-view.py . HEAD index              # 已暂存的改动\n"
               "  python git-diff-view.py . worktree HEAD           # 工作区相对上次提交的全部改动\n"
               "  python git-diff-view.py D:/code/foo HEAD~3 HEAD --open\n"
               "  python git-diff-view.py . HEAD~2 HEAD --no-untracked -o out.html",
    )
    ap.add_argument("repo", help="仓库路径")
    ap.add_argument("src", metavar="from", help="起始端：worktree / index / 任意 rev")
    ap.add_argument("dst", metavar="to", help="目标端：worktree / index / 任意 rev")
    ap.add_argument("-o", "--out", help="输出 HTML 路径（默认 <仓库名>-diff-<from>-<to>.html）")
    ap.add_argument("-U", "--context", type=int, default=3, help="diff 上下文行数（默认 3）")
    ap.add_argument("--no-untracked", action="store_true", help="不把未跟踪文件纳入对比")
    ap.add_argument("--no-highlight", action="store_true",
                    help="关闭语法高亮（大 diff 时可显著提速）")
    ap.add_argument("-w", "--ignore-whitespace", action="store_true", help="忽略空白差异（git -w）")
    ap.add_argument("--title", help="页面标题（默认使用仓库目录名）")
    ap.add_argument("--open", action="store_true", help="生成后用浏览器打开")
    args = ap.parse_args()

    repo = Path(args.repo).expanduser().resolve()
    if not repo.is_dir():
        fail(f"路径不存在或不是目录: {repo}")
    if not is_git_repo(repo):
        fail(f"不是 Git 仓库: {repo}")
    if args.context < 0:
        fail("--context 不能为负数")

    src, dst = args.src, args.dst
    if src == dst and src in (WORKTREE, INDEX):
        fail(f"from 与 to 不能相同：{src}")

    raw = run_git(repo, *build_diff_args(src, dst, args.context, args.ignore_whitespace))
    files = parse_diff(raw)

    worktree_side = None
    if src == WORKTREE:
        worktree_side = "from"
    elif dst == WORKTREE:
        worktree_side = "to"
    if not args.no_untracked and worktree_side:
        files += untracked_filediffs(repo, worktree_side)
    files.sort(key=lambda fd: fd.sort_path)
    n_unt = sum(1 for fd in files if fd.untracked)

    notes: list[str] = []
    if args.context != 3:
        notes.append(f"上下文 {args.context} 行")
    if args.ignore_whitespace:
        notes.append("忽略空白差异")
    if args.no_highlight:
        notes.append("语法高亮已关闭")
    elif not HAS_PYGMENTS:
        notes.append("语法高亮未启用（未安装 Pygments）")
    if worktree_side and args.no_untracked:
        notes.append("未含未跟踪文件")
    elif worktree_side and n_unt:
        notes.append(f"含未跟踪文件 {n_unt} 个")

    title = args.title or repo.name
    page = build_page(title=title, src=src, dst=dst, files=files,
                      notes=notes, hl_on=not args.no_highlight)

    default_name = f"{repo.name}-diff-{safe_name(src)}-{safe_name(dst)}.html"
    out = Path(args.out).expanduser() if args.out else Path.cwd() / default_name
    out = out.resolve()
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(page, encoding="utf-8")

    adds = sum(fd.adds for fd in files)
    dels = sum(fd.dels for fd in files)
    sc = Counter(fd.status for fd in files)
    parts = [f"{STATUS_LABEL[k]} {v}" for k, v in sc.items() if v]
    print(f"仓库: {repo}")
    print(f"范围: {src} → {dst}")
    summary = f"文件: {len(files)} 个 · +{adds} / -{dels} 行"
    if parts:
        summary += f"（{' · '.join(parts)}）"
    print(summary)
    if not files:
        print("提示: 两个状态之间没有差异")
    if not args.no_highlight and not HAS_PYGMENTS:
        print("提示: 未安装 Pygments，已跳过语法高亮（pip install pygments 可启用）")
    print(f"输出: {out}")

    if args.open:
        webbrowser.open(out.as_uri())


if __name__ == "__main__":
    main()
