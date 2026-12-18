#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Reasonix 模型启动器

读取 Reasonix 的全局模型配置（默认 %APPDATA%\\reasonix\\config.toml，可用 REASONIX_HOME 覆盖），
在 Tk 窗口里挑一个模型，写入本目录的 config.toml，然后拉起
agent-tui.exe --adapter acp2rsjp.exe -- --serve --profile reasonix-rs.toml
（acp2rsjp 再按画像启动 reasonix-rs.exe acp）。

用法:
    python switch-model.py          # 打开选择窗口
    python switch-model.py --list   # 只在终端列出模型

实现要点:
    - 模型来源优先 Reasonix 全局 config.toml，找不到时退回本目录 config.toml
    - 本地 config.toml / .env 缺失时，从同目录的 config.toml.example / .env.example 重建
    - 写回时只保留被选中的 provider，密钥统一走本地 .env 的 CUSTOM_API_KEY；
      本地缺失该键时才把源 provider 的 key 补进来
    - 列表底部可自定义填写 API（base_url / key / 模型），填写后直接写入并启动
    - 第一次写入前把原 config.toml（模板）备份为 config.toml.bak
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import threading
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path

try:
    import tomllib
except ModuleNotFoundError:  # Python < 3.11
    tomllib = None

if getattr(sys, "frozen", False):
    PKG = Path(sys.executable).resolve().parent
else:
    PKG = Path(__file__).resolve().parent
CONFIG = PKG / "config.toml"
CONFIG_EXAMPLE = PKG / "config.toml.example"
CONFIG_BAK = PKG / "config.toml.bak"
ENV_FILE = PKG / ".env"
ENV_EXAMPLE = PKG / ".env.example"
PROFILE = PKG / "reasonix-rs.toml"
AGENT_TUI = PKG / "agent-tui.exe"
ACP2RSJP = PKG / "acp2rsjp.exe"
WT = PKG / "t" / "wt.exe"

KEY_SLOT = "CUSTOM_API_KEY"

DETACHED_PROCESS = 0x00000008
CREATE_NEW_PROCESS_GROUP = 0x00000200
CREATE_NEW_CONSOLE = 0x00000010

FONT = ("Microsoft YaHei UI", 10)
FONT_BOLD = ("Microsoft YaHei UI", 10, "bold")
FONT_MONO = ("Consolas", 10)

# 从源 provider 里带过来的可选字段（顺序固定，便于 diff）
EXTRA_KEYS = (
    "context_window",
    "max_output_tokens",
    "idle_timeout_seconds",
    "vision_models",
    "model_overrides",
    "models_url",
    "headers",
    "auth_header",
    "reasoning_protocol",
    "supported_efforts",
    "default_effort",
    "thinking",
    "effort",
    "extra_body",
    "prices",
    "billing_currency",
    "billing_mode",
    "web_search",
    "balance_url",
)


# ---------------------------------------------------------------------------
# 基础 IO


def read_text(path: Path) -> str:
    with open(path, "r", encoding="utf-8", newline="") as f:
        return f.read()


def write_atomic(path: Path, text: str) -> None:
    tmp = path.with_name(path.name + ".tmp")
    with open(tmp, "w", encoding="utf-8", newline="") as f:
        f.write(text)
    os.replace(tmp, path)


def newline_of(text: str) -> str:
    return "\r\n" if "\r\n" in text else "\n"


PLACEHOLDER = re.compile(r"\{\{[^{}]*\}\}")


def is_placeholder(value) -> bool:
    return value is not None and bool(PLACEHOLDER.search(str(value)))


def ensure_local_files() -> list[str]:
    """config.toml / .env 缺失时，从同目录的 .example 重建。"""
    notes: list[str] = []

    if not CONFIG.exists():
        if not CONFIG_EXAMPLE.exists():
            raise FileNotFoundError(f"缺少 {CONFIG.name}，也没有 {CONFIG_EXAMPLE.name}")
        shutil.copyfile(CONFIG_EXAMPLE, CONFIG)
        notes.append(f"已从 {CONFIG_EXAMPLE.name} 重建 {CONFIG.name}")

    if not ENV_FILE.exists():
        if ENV_EXAMPLE.exists():
            shutil.copyfile(ENV_EXAMPLE, ENV_FILE)
            notes.append(f"已从 {ENV_EXAMPLE.name} 重建 {ENV_FILE.name}")
        else:
            write_atomic(ENV_FILE, "")
            notes.append(f"已创建空的 {ENV_FILE.name}")

    # 模板里的 {{apikey}} 之类占位符不能当成真密钥
    text = read_text(ENV_FILE)
    if is_placeholder_value_in_env(text):
        nl = newline_of(text)
        lines = text.split(nl)
        for index, line in enumerate(lines):
            match = ENV_LINE.match(line)
            if match and is_placeholder(match.group(2).strip()):
                lines[index] = f"{match.group(1)}="
        write_atomic(ENV_FILE, nl.join(lines))
    return notes


def is_placeholder_value_in_env(text: str) -> bool:
    return any(
        ENV_LINE.match(line) and is_placeholder(ENV_LINE.match(line).group(2).strip())
        for line in text.splitlines()
    )


def reasonix_home() -> Path:
    env = os.environ.get("REASONIX_HOME", "").strip()
    if env:
        return Path(os.path.expandvars(os.path.expanduser(env)))
    appdata = os.environ.get("APPDATA")
    if appdata:
        return Path(appdata) / "reasonix"
    return Path.home() / ".reasonix"


ENV_LINE = re.compile(r"^\s*(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)$")


def load_env_file(path: Path) -> dict[str, str]:
    out: dict[str, str] = {}
    if not path.exists():
        return out
    for line in read_text(path).splitlines():
        m = ENV_LINE.match(line)
        if not m:
            continue
        value = m.group(2).strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
            value = value[1:-1]
        if is_placeholder(value):
            continue
        out[m.group(1)] = value
    return out


# ---------------------------------------------------------------------------
# 模型数据


@dataclass
class Model:
    id: str
    context: int | None = None
    live: bool = False


@dataclass
class Group:
    name: str
    kind: str
    base_url: str
    api_key_env: str
    api_key: str
    models: list[Model] = field(default_factory=list)
    raw: dict = field(default_factory=dict)
    error: str = ""

    @property
    def has_key(self) -> bool:
        return not self.api_key_env or bool(self.api_key)

    @property
    def host(self) -> str:
        return re.sub(r"^[a-z]+://", "", self.base_url).rstrip("/")


def as_int(value) -> int | None:
    try:
        number = int(value)
    except (TypeError, ValueError):
        return None
    return number if number > 0 else None


COMPAT_SUFFIXES = (
    "/api/claudecode",
    "/api/anthropic",
    "/apps/anthropic",
    "/api/coding",
    "/claudecode",
    "/anthropic",
    "/step_plan",
    "/coding",
    "/claude",
)


def model_fetch_urls(base: str) -> list[str]:
    """和 Reasonix 的 BuildModelFetchURLs 一致：先 {base}/models，再 {base}/v1/models；
    base 带 anthropic/coding 之类的兼容后缀时，再去掉后缀试一次。"""
    urls: list[str] = []

    def add(candidate: str) -> None:
        candidate = candidate.rstrip("/")
        if candidate and candidate not in urls:
            urls.append(candidate)

    add(base + "/models")
    add(base + "/v1/models")
    for suffix in COMPAT_SUFFIXES:
        if base.endswith(suffix):
            trimmed = base[: -len(suffix)]
            add(trimmed + "/models")
            add(trimmed + "/v1/models")
            break
    return urls


def fetch_models(provider: dict, kind: str, api_key: str, timeout: float = 3.5):
    """OpenAI 兼容的 GET /models；失败时返回空列表和原因。"""
    base = str(provider.get("base_url") or "").strip().rstrip("/")
    override = str(provider.get("models_url") or "").strip()
    if override:
        urls = [override]
    elif base:
        urls = model_fetch_urls(base)
    else:
        return [], "缺少 base_url"

    headers = {"Accept": "application/json"}
    if api_key:
        if kind == "anthropic" and not provider.get("auth_header"):
            headers["x-api-key"] = api_key
            headers["anthropic-version"] = "2023-06-01"
        else:
            headers["Authorization"] = "Bearer " + api_key

    last = ""
    for url in urls:
        try:
            request = urllib.request.Request(url, headers=headers)
            with urllib.request.urlopen(request, timeout=timeout) as response:
                body = response.read(2_000_000)
        except urllib.error.HTTPError as error:
            last = f"HTTP {error.code}"
            continue
        except (urllib.error.URLError, OSError, ValueError) as error:
            reason = getattr(error, "reason", None) or error
            last = f"连不上（{reason}）"
            continue
        try:
            payload = json.loads(body.decode("utf-8", "replace"))
        except ValueError:
            last = "非 JSON 响应"
            continue
        rows = payload.get("data") if isinstance(payload, dict) else payload
        if not isinstance(rows, list):
            last = "响应里没有 data 列表"
            continue
        models: list[Model] = []
        for row in rows:
            if isinstance(row, dict):
                model_id = str(row.get("id") or row.get("name") or "").strip()
                context = as_int(row.get("context_length") or row.get("context_window"))
            else:
                model_id, context = str(row).strip(), None
            if model_id:
                models.append(Model(model_id, context, live=True))
        return models, ""
    return [], f"拉取失败：{last}" if last else "拉取失败"


def build_groups(providers: list[dict], env: dict[str, str]) -> list[Group]:
    groups: list[Group] = []
    for provider in providers:
        name = str(provider.get("name") or "").strip() or "default"
        base = str(provider.get("base_url") or "").strip()
        if is_placeholder(name) or is_placeholder(base):
            continue
        kind = str(provider.get("kind") or "openai").strip().lower()
        key_env = str(provider.get("api_key_env") or "").strip()
        key = env.get(key_env, "").strip() if key_env else ""

        declared: list[str] = []
        for item in provider.get("models") or []:
            mid = str(item).strip()
            if mid and not is_placeholder(mid) and mid not in declared:
                declared.append(mid)
        single = str(provider.get("model") or "").strip()
        if single and not is_placeholder(single) and single not in declared:
            declared.append(single)
        default = str(provider.get("default") or "").strip()
        if default and not is_placeholder(default) and default not in declared:
            declared.append(default)

        group = Group(name, kind, base, key_env, key, raw=dict(provider))
        overrides = provider.get("model_overrides")
        overrides = overrides if isinstance(overrides, dict) else {}

        live, error = fetch_models(provider, kind, key)
        group.error = error
        live_ctx = {m.id: m.context for m in live if m.context}
        seen = set()

        for mid in declared:
            ctx = live_ctx.get(mid)
            slot = overrides.get(mid)
            if ctx is None and isinstance(slot, dict):
                ctx = as_int(slot.get("context_window"))
            if ctx is None:
                ctx = as_int(provider.get("context_window"))
            group.models.append(Model(mid, ctx, live=mid in live_ctx))
            seen.add(mid)
        for model in live:
            if model.id not in seen:
                group.models.append(model)
                seen.add(model.id)

        group.models.sort(key=lambda m: m.id.casefold())
        groups.append(group)
    return groups


def load_groups() -> tuple[Path, list[Group]]:
    """优先读 Reasonix 全局配置；读不到时退回本目录的 config.toml。"""
    if tomllib is None:
        raise RuntimeError("需要 Python 3.11+ 的 tomllib")

    attempts: list[str] = []
    seen: set[Path] = set()
    for source in (reasonix_home() / "config.toml", CONFIG):
        if source in seen:
            continue
        seen.add(source)
        if not source.exists():
            attempts.append(f"{source}（不存在）")
            continue
        try:
            data = tomllib.loads(read_text(source))
        except tomllib.TOMLDecodeError as error:
            attempts.append(f"{source}（解析失败：{error}）")
            continue
        providers = [p for p in data.get("providers") or [] if isinstance(p, dict)]
        groups = build_groups(providers, load_env_file(source.parent / ".env"))
        if not groups:
            attempts.append(f"{source}（没有可用的 provider）")
            continue
        return source, groups

    raise FileNotFoundError("找不到可用的模型配置：" + "；".join(attempts))


# ---------------------------------------------------------------------------
# 写回 config.toml


def toml_key(key: str) -> str:
    return key if re.fullmatch(r"[A-Za-z0-9_-]+", key) else json.dumps(key, ensure_ascii=False)


def toml_value(value) -> str:
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, float):
        return repr(value)
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False)
    if isinstance(value, (list, tuple)):
        return "[" + ", ".join(toml_value(item) for item in value) + "]"
    if isinstance(value, dict):
        parts = [f"{toml_key(str(k))} = {toml_value(v)}" for k, v in value.items()]
        return "{ " + ", ".join(parts) + " }"
    return json.dumps(str(value), ensure_ascii=False)


def render_provider(group: Group, model: Model) -> list[str]:
    rows: list[tuple[str, object]] = [
        ("name", group.name),
        ("kind", group.kind or "openai"),
    ]
    if group.base_url:
        rows.append(("base_url", group.base_url))
    rows.append(("models", [m.id for m in group.models]))
    rows.append(("default", model.id))
    rows.append(("api_key_env", KEY_SLOT if group.api_key else ""))

    extras: dict = {}
    for key in EXTRA_KEYS:
        if key in group.raw:
            extras[key] = group.raw[key]

    have_context = [m for m in group.models if m.context]
    if have_context:
        merged = {}
        raw_overrides = extras.get("model_overrides")
        if isinstance(raw_overrides, dict):
            for key, value in raw_overrides.items():
                merged[key] = dict(value) if isinstance(value, dict) else value
        for item in have_context:
            slot = merged.get(item.id)
            slot = dict(slot) if isinstance(slot, dict) else {}
            slot["context_window"] = item.context
            merged[item.id] = slot
        extras["model_overrides"] = merged
        if model.context:
            extras["context_window"] = model.context

    for key in EXTRA_KEYS:
        if key in extras:
            value = extras[key]
            if value in (None, "", [], {}):
                continue
            rows.append((key, value))

    width = max(len(key) for key, _ in rows)
    body = [f"{key.ljust(width)} = {toml_value(value)}" for key, value in rows]
    return ["[[providers]]"] + body


def replace_provider_section(text: str, block: list[str]) -> str:
    nl = newline_of(text)
    lines = text.split(nl)

    start = None
    for index, line in enumerate(lines):
        if line.strip() == "[[providers]]":
            start = index
            break

    if start is None:
        insert_at = len(lines)
        for index, line in enumerate(lines):
            stripped = line.strip()
            if stripped.startswith("[") and not stripped.startswith("[["):
                insert_at = index
                break
        lines[insert_at:insert_at] = block + [""]
        return nl.join(lines)

    end = len(lines)
    for index in range(start + 1, len(lines)):
        if lines[index].strip().startswith("["):
            end = index
            break
    while end > start + 1 and not lines[end - 1].strip():
        end -= 1
    lines[start:end] = block + [""]
    return nl.join(lines)


def write_config(group: Group, model: Model, force_key: bool = False) -> list[str]:
    notes: list[str] = []
    text = read_text(CONFIG)
    nl = newline_of(text)
    ref = f"{group.name}/{model.id}"

    lines = text.split(nl)
    replaced = False
    for index, line in enumerate(lines):
        if re.match(r"^\s*default_model\s*=", line):
            lines[index] = f"default_model = {toml_value(ref)}"
            replaced = True
            break
    if not replaced:
        insert_at = 0
        while insert_at < len(lines):
            stripped = lines[insert_at].strip()
            if stripped and not stripped.startswith("#"):
                break
            insert_at += 1
        lines.insert(insert_at, f"default_model = {toml_value(ref)}")
    text = nl.join(lines)

    text = replace_provider_section(text, render_provider(group, model))

    if not CONFIG_BAK.exists():
        write_atomic(CONFIG_BAK, read_text(CONFIG))
        notes.append(f"模板已备份为 {CONFIG_BAK.name}")
    write_atomic(CONFIG, text)
    notes.append(f"已写入 {CONFIG.name}：default_model = {ref}")

    notes.extend(ensure_env_key(group, force_key))
    return notes


def set_env_key(value: str) -> None:
    text = read_text(ENV_FILE) if ENV_FILE.exists() else ""
    nl = newline_of(text) if text else "\n"
    lines = text.split(nl) if text else []
    for index, line in enumerate(lines):
        if re.match(rf"^\s*(?:export\s+)?{KEY_SLOT}\s*=", line):
            lines[index] = f"{KEY_SLOT}={value}"
            break
    else:
        while lines and not lines[-1].strip():
            lines.pop()
        lines.append(f"{KEY_SLOT}={value}")
    while lines and not lines[-1].strip():
        lines.pop()
    write_atomic(ENV_FILE, nl.join(lines) + nl)


def ensure_env_key(group: Group, force: bool = False) -> list[str]:
    current = load_env_file(ENV_FILE).get(KEY_SLOT, "").strip()

    if not force:
        if current:
            if group.api_key and current != group.api_key:
                return [f"密钥沿用本地 .env 的 {KEY_SLOT}"]
            return []
        if not group.api_key:
            return []

    if not group.api_key:
        return []

    set_env_key(group.api_key)
    source = group.api_key_env or "填写的 API Key"
    return [f"已把 {source} 写入本地 .env 的 {KEY_SLOT}"]


def current_default() -> str:
    if not CONFIG.exists():
        return ""
    match = re.search(r'(?ms)^\s*default_model\s*=\s*"([^"]*)"', read_text(CONFIG))
    return match.group(1) if match else ""


# ---------------------------------------------------------------------------
# 启动链路


def spawn_chain() -> None:
    missing = [p.name for p in (AGENT_TUI, ACP2RSJP, PROFILE) if not p.exists()]
    if missing:
        raise FileNotFoundError("缺少 " + "、".join(missing))

    args = [str(AGENT_TUI), "--adapter", str(ACP2RSJP), "--", "--serve", "--profile", str(PROFILE)]
    if WT.exists():
        command = [str(WT), "-d", str(PKG), *args]
        flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
    else:
        command = args
        flags = CREATE_NEW_CONSOLE

    subprocess.Popen(
        command,
        cwd=str(PKG),
        creationflags=flags,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        close_fds=True,
    )


# ---------------------------------------------------------------------------
# Tk 界面


class Launcher:
    def __init__(self, groups: list[Group]):
        import tkinter as tk
        from tkinter import messagebox, ttk

        self.tk = tk
        self.ttk = ttk
        self.messagebox = messagebox
        self.groups = groups
        self.iid_map: dict[str, tuple[Group, Model]] = {}
        self.busy = False

        self.root = tk.Tk()
        self.root.title("Reasonix 模型启动器")
        self.root.geometry("820x560")
        self.root.minsize(660, 440)
        self.root.protocol("WM_DELETE_WINDOW", self.root.destroy)
        icon = PKG / "t" / "terminal.ico"
        if icon.exists():
            try:
                self.root.iconbitmap(default=str(icon))
            except tk.TclError:
                pass

        style = ttk.Style(self.root)
        try:
            style.theme_use("vista")
        except tk.TclError:
            pass
        style.configure("Treeview", font=FONT_MONO, rowheight=24)
        style.configure("Treeview.Heading", font=FONT_BOLD)
        style.configure("TLabel", font=FONT)
        style.configure("TButton", font=FONT)
        style.configure("Launch.TButton", font=FONT_BOLD)

        self.build()
        self.rebuild_tree()
        self.select_current()

    def build(self) -> None:
        tk, ttk = self.tk, self.ttk

        header = ttk.Frame(self.root, padding=(14, 12, 14, 6))
        header.pack(fill="x")
        ttk.Label(header, text="选择模型，写入 config.toml 后启动 Agent", font=FONT_BOLD).pack(anchor="w")

        toolbar = ttk.Frame(self.root, padding=(14, 4, 14, 6))
        toolbar.pack(fill="x")
        ttk.Label(toolbar, text="搜索").pack(side="left", padx=(0, 6))
        self.filter_var = tk.StringVar()
        self.filter_var.trace_add("write", lambda *_: self.rebuild_tree())
        search = ttk.Entry(toolbar, textvariable=self.filter_var, font=FONT)
        search.pack(side="left", fill="x", expand=True)
        search.focus_set()
        ttk.Button(toolbar, text="刷新", command=self.reload).pack(side="left", padx=(8, 0))

        body = ttk.Frame(self.root, padding=(14, 0, 14, 0))
        body.pack(fill="both", expand=True)
        self.tree = ttk.Treeview(body, columns=("ctx", "pad"), show="tree headings", selectmode="browse")
        self.tree.heading("#0", text="模型 / 连接", anchor="w")
        self.tree.heading("ctx", text="上下文", anchor="center")
        self.tree.heading("pad", text="")
        self.tree.column("#0", width=470, minwidth=320, stretch=True)
        self.tree.column("ctx", width=140, minwidth=120, stretch=False, anchor="e")
        self.tree.column("pad", width=14, minwidth=14, stretch=False)
        self.tree.tag_configure("group", font=FONT_BOLD, foreground="#2f4f6f")
        self.tree.tag_configure("model", font=FONT_MONO)
        self.tree.tag_configure("missing", font=FONT_MONO, foreground="#9a9a9a")
        scroll = ttk.Scrollbar(body, orient="vertical", command=self.tree.yview)
        self.tree.configure(yscrollcommand=scroll.set)
        self.tree.pack(side="left", fill="both", expand=True)
        scroll.pack(side="right", fill="y")

        self.tree.bind("<<TreeviewSelect>>", self.on_select)
        self.tree.bind("<Double-1>", self.on_double_click)

        footer = ttk.Frame(self.root, padding=(14, 8, 14, 10))
        footer.pack(fill="x")
        ttk.Button(footer, text="或自定义填写API", command=self.custom_api).pack(side="left")
        self.launch_button = ttk.Button(footer, text="启动", style="Launch.TButton", command=self.launch)
        self.launch_button.pack(side="right", padx=(8, 0))
        self.launch_button.state(["disabled"])
        ttk.Button(footer, text="退出", command=self.root.destroy).pack(side="right")

        self.root.bind("<Return>", lambda _e: self.launch())
        self.root.bind("<Escape>", lambda _e: self.root.destroy())
        self.root.bind("<F5>", lambda _e: self.reload())

    # -- 列表 ---------------------------------------------------------------

    def rebuild_tree(self) -> None:
        query = self.filter_var.get().strip().casefold()
        self.tree.delete(*self.tree.get_children())
        self.iid_map.clear()

        for group in self.groups:
            models = [m for m in group.models if not query or query in m.id.casefold() or query in group.name.casefold()]
            if not models:
                continue
            label = group.name
            if group.api_key_env and not group.api_key:
                label += "   缺少 " + group.api_key_env
            parent = self.tree.insert("", "end", text=f"{label}    {group.host}", open=True, tags=("group",))
            for model in models:
                text = ("⚠ " if not group.has_key else "") + model.id
                values = (f"{model.context:,}" if model.context else "—", "")
                tags = ("model", "missing") if not group.has_key else ("model",)
                iid = self.tree.insert(parent, "end", text=text, values=values, tags=tags)
                self.iid_map[iid] = (group, model)

        self.on_select()

    def selected(self) -> tuple[Group, Model] | None:
        selection = self.tree.selection()
        if not selection:
            return None
        return self.iid_map.get(selection[0])

    def on_select(self, _event=None) -> None:
        self.launch_button.state(["!disabled"] if self.selected() else ["disabled"])

    def on_double_click(self, event) -> None:
        iid = self.tree.identify_row(event.y)
        if iid in self.iid_map:
            self.tree.selection_set(iid)
            self.launch()

    def select_current(self) -> None:
        ref = current_default()
        if not ref:
            return
        provider, _, model = ref.partition("/")
        for iid, (group, item) in self.iid_map.items():
            if (not model and item.id == provider) or (model and group.name == provider and item.id == model):
                self.tree.selection_set(iid)
                self.tree.see(iid)
                self.on_select()
                return

    # -- 动作 ---------------------------------------------------------------

    def reload(self) -> None:
        if self.busy:
            return
        threading.Thread(target=self._load, daemon=True).start()

    def _load(self) -> None:
        try:
            _source, groups = load_groups()
        except Exception as error:  # noqa: BLE001 - 直接展示给用户
            message = f"读取失败：{error}"
            self.root.after(0, lambda: self.messagebox.showerror("Reasonix 模型启动器", message))
            return
        self.root.after(0, lambda: self.apply(groups))

    def apply(self, groups: list[Group]) -> None:
        self.groups = groups
        self.filter_var.set("")
        self.rebuild_tree()
        self.select_current()

    def custom_api(self) -> None:
        if self.busy:
            return
        CustomApiDialog(self).open()

    def launch(self) -> None:
        if self.busy:
            return
        entry = self.selected()
        if entry is None:
            return
        group, model = entry
        if group.api_key_env and not group.api_key:
            self.messagebox.showerror(
                "缺少 API Key",
                f"provider {group.name} 需要 {group.api_key_env}，"
                f"但 {reasonix_home() / '.env'} 里没有。补上后点“刷新”再试。",
            )
            return

        self.busy = True
        self.launch_button.state(["disabled"])
        try:
            notes = write_config(group, model)
        except Exception as error:  # noqa: BLE001
            self.busy = False
            self.launch_button.state(["!disabled"])
            self.messagebox.showerror("写入失败", str(error))
            return

        try:
            spawn_chain()
        except Exception as error:  # noqa: BLE001
            self.busy = False
            self.launch_button.state(["!disabled"])
            self.messagebox.showerror("启动失败", str(error))
            return

        print("  ".join(notes), flush=True)
        self.root.destroy()

    def run(self) -> None:
        self.root.mainloop()


class CustomApiDialog:
    """手工填写 base_url / key / 模型，写入 config.toml 后直接启动。"""

    def __init__(self, parent: Launcher):
        tk = parent.tk
        ttk = parent.ttk
        self.parent = parent
        self.tk = tk
        self.ttk = ttk
        self.messagebox = parent.messagebox
        self.busy = False

        top = tk.Toplevel(parent.root)
        self.top = top
        top.title("自定义 API")
        top.transient(parent.root)
        top.geometry("600x520")
        top.minsize(520, 460)
        top.protocol("WM_DELETE_WINDOW", self.close)

        body = ttk.Frame(top, padding=(16, 14, 16, 6))
        body.pack(fill="both", expand=True)
        body.columnconfigure(1, weight=1)
        body.rowconfigure(4, weight=1)

        self.name_var = tk.StringVar(value="custom")
        self.kind_var = tk.StringVar(value="openai")
        self.base_var = tk.StringVar()
        self.key_var = tk.StringVar()
        self.ctx_var = tk.StringVar()

        ttk.Label(body, text="名称").grid(row=0, column=0, sticky="w", pady=6, padx=(0, 10))
        name = ttk.Entry(body, textvariable=self.name_var, font=FONT)
        name.grid(row=0, column=1, sticky="ew", pady=6)
        ttk.Label(body, text="类型").grid(row=1, column=0, sticky="w", pady=6, padx=(0, 10))
        kind = ttk.Combobox(body, textvariable=self.kind_var, values=("openai", "anthropic"),
                            state="readonly", width=12, font=FONT)
        kind.grid(row=1, column=1, sticky="w", pady=6)
        ttk.Label(body, text="Base URL").grid(row=2, column=0, sticky="w", pady=6, padx=(0, 10))
        base = ttk.Entry(body, textvariable=self.base_var, font=FONT_MONO)
        base.grid(row=2, column=1, sticky="ew", pady=6)
        ttk.Label(body, text="API Key").grid(row=3, column=0, sticky="w", pady=6, padx=(0, 10))
        key = ttk.Entry(body, textvariable=self.key_var, font=FONT_MONO, show="*")
        key.grid(row=3, column=1, sticky="ew", pady=6)
        ttk.Label(body, text="模型").grid(row=4, column=0, sticky="nw", pady=6, padx=(0, 10))
        box = ttk.Frame(body)
        box.grid(row=4, column=1, sticky="nsew", pady=6)
        self.models_text = tk.Text(box, height=7, font=FONT_MONO, wrap="none", undo=True)
        scroll = ttk.Scrollbar(box, orient="vertical", command=self.models_text.yview)
        self.models_text.configure(yscrollcommand=scroll.set)
        self.models_text.pack(side="left", fill="both", expand=True)
        scroll.pack(side="right", fill="y")
        ttk.Label(body, text="上下文").grid(row=5, column=0, sticky="w", pady=6, padx=(0, 10))
        ctx = ttk.Entry(body, textvariable=self.ctx_var, font=FONT_MONO, width=16)
        ctx.grid(row=5, column=1, sticky="w", pady=6)

        bar = ttk.Frame(top, padding=(16, 6, 16, 12))
        bar.pack(fill="x")
        self.status = ttk.Label(bar, text="")
        self.status.pack(side="left")
        self.launch_button = ttk.Button(bar, text="启动", style="Launch.TButton", command=self.confirm)
        self.launch_button.pack(side="right", padx=(8, 0))
        ttk.Button(bar, text="取消", command=self.close).pack(side="right")
        self.fetch_button = ttk.Button(bar, text="拉取模型", command=self.fetch)
        self.fetch_button.pack(side="right", padx=(0, 8))

        for widget in (name, kind, base, key, ctx):
            widget.bind("<Return>", lambda _e: self.confirm())

    def open(self) -> None:
        self.top.grab_set()
        self.top.focus_set()

    def close(self) -> None:
        if self.busy:
            return
        self.top.destroy()

    # -- 动作 ---------------------------------------------------------------

    def fetch(self) -> None:
        if self.busy:
            return
        base = self.base_var.get().strip()
        if not base.startswith(("http://", "https://")):
            self.messagebox.showerror("自定义 API", "Base URL 需要以 http:// 或 https:// 开头", parent=self.top)
            return

        self.busy = True
        self.fetch_button.state(["disabled"])
        self.status.configure(text="正在拉取模型……")
        args = (base, self.kind_var.get().strip() or "openai", self.key_var.get().strip())
        threading.Thread(target=self._fetch, args=args, daemon=True).start()

    def _fetch(self, base: str, kind: str, key: str) -> None:
        models, error = fetch_models({"base_url": base}, kind, key, timeout=6.0)

        def apply() -> None:
            self.busy = False
            self.fetch_button.state(["!disabled"])
            if error or not models:
                self.status.configure(text=error or "没有拉到模型")
                return
            ids = [m.id for m in models]
            self.models_text.delete("1.0", "end")
            self.models_text.insert("1.0", "\n".join(ids))
            self.status.configure(text=f"已拉取 {len(ids)} 个模型")

        try:
            self.top.after(0, apply)
        except self.tk.TclError:
            pass

    def confirm(self) -> None:
        if self.busy:
            return
        name = self.name_var.get().strip() or "custom"
        if "/" in name:
            self.messagebox.showerror("自定义 API", "名称里不能有 /", parent=self.top)
            return

        base = self.base_var.get().strip()
        if not base.startswith(("http://", "https://")):
            self.messagebox.showerror("自定义 API", "Base URL 需要以 http:// 或 https:// 开头", parent=self.top)
            return

        text = self.models_text.get("1.0", "end")
        ids: list[str] = []
        for item in re.split(r"[\s,，、;；]+", text):
            item = item.strip()
            if item and item not in ids:
                ids.append(item)
        if not ids:
            self.messagebox.showerror("自定义 API", "至少填写一个模型名", parent=self.top)
            return

        ctx_text = self.ctx_var.get().strip().replace(",", "").replace("，", "")
        ctx = None
        if ctx_text:
            ctx = as_int(ctx_text)
            if ctx is None:
                self.messagebox.showerror("自定义 API", "上下文要填正整数", parent=self.top)
                return

        group = Group(name, self.kind_var.get().strip() or "openai", base, "", self.key_var.get().strip())
        group.models = [Model(model_id, ctx) for model_id in ids]
        model = group.models[0]

        self.busy = True
        self.launch_button.state(["disabled"])
        try:
            notes = write_config(group, model, force_key=True)
        except Exception as error:  # noqa: BLE001
            self.busy = False
            self.launch_button.state(["!disabled"])
            self.messagebox.showerror("写入失败", str(error), parent=self.top)
            return

        try:
            spawn_chain()
        except Exception as error:  # noqa: BLE001
            self.busy = False
            self.launch_button.state(["!disabled"])
            self.messagebox.showerror("启动失败", str(error), parent=self.top)
            return

        print("  ".join(notes), flush=True)
        self.parent.root.destroy()


# ---------------------------------------------------------------------------
# 终端入口


def print_groups(source: Path, groups: list[Group]) -> None:
    print(f"Reasonix 模型（来源 {source}）")
    ref = current_default()
    for group in groups:
        mark = "OK " if group.has_key else "缺密钥"
        print(f"[{mark}] {group.name}  {group.base_url}  密钥={group.api_key_env or '无'}")
        if group.error:
            print(f"          {group.error}")
        for model in group.models:
            suffix = f"  ctx={model.context:,}" if model.context else ""
            star = "  *当前" if ref in (f"{group.name}/{model.id}", model.id) else ""
            print(f"          - {model.id}{suffix}{star}")


def fail(message: str, gui: bool) -> int:
    print(message, file=sys.stderr)
    if gui:
        try:
            from tkinter import messagebox

            messagebox.showerror("Reasonix 模型启动器", message)
        except Exception:  # noqa: BLE001 - 窗口都开不了就只能留在终端里
            pass
    return 1


def main(argv: list[str]) -> int:
    gui = "--list" not in argv

    try:
        notes = ensure_local_files()
    except Exception as error:  # noqa: BLE001
        return fail(f"本地配置文件缺失：{error}", gui)

    try:
        source, groups = load_groups()
    except Exception as error:  # noqa: BLE001
        return fail(f"读取模型失败：{error}", gui)

    if not gui:
        for note in notes:
            print(note, file=sys.stderr)
        print_groups(source, groups)
        return 0

    missing = [p.name for p in (AGENT_TUI, ACP2RSJP, PROFILE) if not p.exists()]
    if missing:
        return fail("启动链缺少：" + "、".join(missing), True)

    Launcher(groups).run()
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
