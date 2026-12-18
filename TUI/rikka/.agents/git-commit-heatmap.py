#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""生成任意 Git 仓库的提交时间热力图（纯标准库，无第三方依赖）

热力图横轴是 0-23 点，纵轴是日期，格子颜色/数字表示该小时提交数
下方附按小时汇总柱状图与凌晨/上午/下午/晚上占比

默认输出为内嵌图表的 HTML 页面（便于浏览器直接查看），--svg 时输出纯 SVG

用法:
    python git-commit-heatmap.py <仓库路径>
    python git-commit-heatmap.py . --days 30 --open
    python git-commit-heatmap.py . --svg -o chart.svg
    python git-commit-heatmap.py D:/code/foo --author "someone" --utc
"""

from __future__ import annotations

import argparse
import subprocess
import sys
import webbrowser
from collections import Counter
from datetime import date, datetime, timedelta, timezone
from html import escape
from pathlib import Path

# GitHub 风格绿色梯度，0 表示无提交
GREEN = ["#ebedf0", "#b7e4c7", "#74c69d", "#40916c", "#1b4332"]
FONT = "ui-sans-serif, -apple-system, 'Segoe UI', 'Microsoft YaHei', sans-serif"
PERIODS = [("00-05 凌晨", range(0, 6)), ("06-11 上午", range(6, 12)),
           ("12-17 下午", range(12, 18)), ("18-23 晚上", range(18, 24))]


def fail(msg: str, code: int = 1) -> None:
    print(f"错误: {msg}", file=sys.stderr)
    raise SystemExit(code)


def run_git(repo: Path, *args: str) -> str:
    try:
        proc = subprocess.run(
            ["git", "-C", str(repo), *args],
            capture_output=True, text=True, encoding="utf-8", errors="replace",
        )
    except FileNotFoundError:
        fail("未找到 git，可执行文件不在 PATH 中")
    if proc.returncode != 0:
        fail(f"git {' '.join(args)} 失败\n{proc.stderr.strip()}")
    return proc.stdout


def load_timestamps(repo: Path, rev: str, author: str | None, no_merges: bool) -> list[int]:
    args = ["log", "--pretty=format:%at"]
    if author:
        args.append(f"--author={author}")
    if no_merges:
        args.append("--no-merges")
    args.append(rev)
    out = run_git(repo, *args)
    return [int(line) for line in out.splitlines() if line.strip()]


def is_git_repo(repo: Path) -> bool:
    try:
        return subprocess.run(
            ["git", "-C", str(repo), "rev-parse", "--git-dir"],
            capture_output=True,
        ).returncode == 0
    except FileNotFoundError:
        fail("未找到 git，可执行文件不在 PATH 中")


def pick_metrics(rows: int) -> tuple[int, int, int, int]:
    """返回 (格子高, 格子间距, 日期字号, 左侧留白)"""
    if rows <= 60:
        return 25, 4, 12, 72
    if rows <= 120:
        return 18, 3, 10, 66
    if rows <= 240:
        return 14, 2, 9, 60
    if rows <= 400:
        return 11, 2, 8, 56
    return 8, 1, 7, 52


def level(count: int, peak: int) -> int:
    if count <= 0:
        return 0
    ratio = count / peak
    if ratio <= 0.25:
        return 1
    if ratio <= 0.5:
        return 2
    if ratio <= 0.75:
        return 3
    return 4


def build_svg(
    *,
    title: str,
    range_start: date,
    range_end: date,
    days: list[date],
    cell: int,
    gap: int,
    day_font: int,
    left: int,
    day_hour: Counter,
    day_totals: Counter,
    hour_totals: list[int],
    total: int,
    author: str | None,
    utc: bool,
    compact: bool,
) -> tuple[str, int, int]:
    cell_w, cell_h = cell, cell
    grid_w = 24 * (cell_w + gap) - gap
    grid_h = len(days) * (cell_h + gap) - gap
    width = left + grid_w + 52

    top = 100
    legend_y = top + grid_h + 28
    bar_title_y = legend_y + 46
    bar_top = bar_title_y + 20
    bar_h = 170
    bar_bottom = bar_top + bar_h
    summary_title_y = bar_bottom + 58
    summary_y = summary_title_y + 22
    height = summary_y + 34

    peak = max(day_hour.values()) if day_hour else 1
    peak_day, peak_day_n = day_totals.most_common(1)[0]
    peak_hour = max(range(24), key=lambda h: hour_totals[h])
    today = datetime.now(timezone.utc if utc else None).date()

    def day_label(d: date) -> str:
        return f"{d.month:02d}-{d.day:02d}"

    def tooltip(d: date, h: int, c: int) -> str:
        when = f"{d.isoformat()} {h:02d}:00-{h:02d}:59"
        return escape(f"{when} · {c} 个提交" if c else f"{when} · 无提交")

    p: list[str] = []
    add = p.append
    add(
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" '
        f'viewBox="0 0 {width} {height}" font-family="{FONT}">'
    )
    add(f'<rect width="100%" height="100%" fill="#ffffff"/>')
    add(f'<text x="{left}" y="42" font-size="22" font-weight="700" fill="#111827">{escape(title)}</text>')

    meta = f"{range_start.isoformat()} → {range_end.isoformat()} · 共 {total} 个提交"
    meta += f" · 峰值 {peak_day.isoformat()}（{peak_day_n}）"
    if author:
        meta += f" · 作者 {escape(author)}"
    if compact:
        meta += " · 仅显示有提交的日期"
    meta += " · UTC" if utc else " · 本地时区"
    add(f'<text x="{left}" y="68" font-size="13" fill="#6b7280">{meta}</text>')

    # 顶部小时刻度
    for h in range(24):
        x = left + h * (cell_w + gap) + cell_w / 2
        add(f'<text x="{x}" y="{top - 14}" font-size="10" fill="#9ca3af" text-anchor="middle">{h:02d}</text>')
    add(f'<text x="{left - 14}" y="{top - 14}" font-size="10" fill="#9ca3af" text-anchor="end">小时</text>')

    # 日期行
    show_text = cell_h >= 14
    for r, d in enumerate(days):
        y = top + r * (cell_h + gap)
        is_today = d == today
        label_color = "#b45309" if is_today else "#374151"
        weight = ' font-weight="700"' if is_today else ""
        add(
            f'<text x="{left - 12}" y="{y + cell_h * 0.72}" font-size="{day_font}" '
            f'fill="{label_color}" text-anchor="end"{weight}>{day_label(d)}</text>'
        )
        if show_text:
            add(
                f'<text x="{left + grid_w + 10}" y="{y + cell_h * 0.72}" font-size="9" '
                f'fill="#9ca3af">{day_totals.get(d, 0)}</text>'
            )
        if is_today:
            add(
                f'<rect x="{left - 2}" y="{y - 2}" width="{grid_w + 4}" height="{cell_h + 4}" '
                f'rx="5" fill="none" stroke="#f59e0b" stroke-width="1.5"/>'
            )
        for h in range(24):
            c = day_hour.get((d, h), 0)
            x = left + h * (cell_w + gap)
            lv = level(c, peak)
            stroke = ' stroke="#ffffff" stroke-width="0.5"' if c else ""
            add(
                f'<rect x="{x}" y="{y}" width="{cell_w}" height="{cell_h}" rx="4" '
                f'fill="{GREEN[lv]}"{stroke}><title>{tooltip(d, h, c)}</title></rect>'
            )
            if show_text and c:
                text = str(c) if c < 100 else "99+"
                size = 10 if len(text) == 1 else 8 if len(text) == 2 else 7
                if cell_h < 16:
                    size = min(size, 7)
                fill = "#ffffff" if lv >= 3 else "#14532d"
                add(
                    f'<text x="{x + cell_w / 2}" y="{y + cell_h * 0.71}" font-size="{size}" '
                    f'font-weight="600" fill="{fill}" text-anchor="middle" '
                    f'pointer-events="none">{text}</text>'
                )

    # 图例
    add(f'<text x="{left}" y="{legend_y}" font-size="11" fill="#6b7280">少</text>')
    for i in range(5):
        add(f'<rect x="{left + 22 + i * 20}" y="{legend_y - 11}" width="14" height="14" rx="3" fill="{GREEN[i]}"/>')
    add(f'<text x="{left + 128}" y="{legend_y}" font-size="11" fill="#6b7280">多 · 单小时最多 {peak} 个</text>')

    # 按小时柱状图
    add(f'<text x="{left}" y="{bar_title_y}" font-size="15" font-weight="600" fill="#111827">按小时汇总（24 小时制）</text>')
    bar_max = max(hour_totals) or 1
    slot = grid_w / 24
    bar_w = min(30, max(6, slot - 8))
    for h, v in enumerate(hour_totals):
        x = left + h * slot + (slot - bar_w) / 2
        if v:
            bh = max(2, round(v / bar_max * bar_h))
            y = bar_top + bar_h - bh
            fill = "#1b4332" if v >= bar_max * 0.75 else "#40916c"
            add(
                f'<rect x="{x}" y="{y}" width="{bar_w}" height="{bh}" rx="3" fill="{fill}">'
                f'<title>{h:02d}:00 时段 · {v} 个提交</title></rect>'
            )
            add(f'<text x="{x + bar_w / 2}" y="{y - 6}" font-size="10" fill="#6b7280" text-anchor="middle">{v}</text>')
        else:
            add(f'<text x="{x + bar_w / 2}" y="{bar_top + bar_h - 6}" font-size="10" fill="#d1d5db" text-anchor="middle">0</text>')
        add(f'<text x="{x + bar_w / 2}" y="{bar_top + bar_h + 18}" font-size="10" fill="#9ca3af" text-anchor="middle">{h:02d}</text>')
    add(f'<line x1="{left}" y1="{bar_top + bar_h}" x2="{left + grid_w}" y2="{bar_top + bar_h}" stroke="#e5e7eb"/>')

    # 时段占比
    add(f'<text x="{left}" y="{summary_title_y}" font-size="15" font-weight="600" fill="#111827">时段占比</text>')
    chip = grid_w / 4
    for i, (label, hours) in enumerate(PERIODS):
        n = sum(hour_totals[h] for h in hours)
        pct = n / total * 100 if total else 0
        cx = left + i * chip
        add(f'<rect x="{cx}" y="{summary_y - 2}" width="12" height="12" rx="3" fill="{GREEN[i + 1]}"/>')
        add(f'<text x="{cx + 18}" y="{summary_y + 9}" font-size="11" fill="#374151">{label} {n}（{pct:.0f}%）</text>')

    add("</svg>")
    return "\n".join(p), width, height


def build_html(svg: str, *, title: str) -> str:
    """把 SVG 内嵌进独立 HTML 页面：居中展示、随窗口缩放。"""
    return f"""<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{escape(title)}</title>
<style>
  body {{ margin: 0; min-height: 100vh; box-sizing: border-box; background: #f3f4f6;
         display: flex; justify-content: center; padding: 24px 16px; }}
  figure {{ margin: 0; background: #ffffff; border-radius: 12px;
           box-shadow: 0 1px 3px rgba(17, 24, 39, 0.12); padding: 10px; max-width: 100%; }}
  figure svg {{ display: block; max-width: 100%; height: auto; }}
</style>
</head>
<body>
<figure>
{svg}
</figure>
</body>
</html>
"""


def main() -> None:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    if hasattr(sys.stderr, "reconfigure"):
        sys.stderr.reconfigure(encoding="utf-8", errors="replace")

    ap = argparse.ArgumentParser(
        description="生成 Git 仓库提交时间热力图（默认输出 HTML 页面，--svg 输出纯 SVG）",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="示例:\n"
               "  python git-commit-heatmap.py . --days 30 --open\n"
               "  python git-commit-heatmap.py . --svg -o chart.svg\n"
               "  python git-commit-heatmap.py D:/code/foo --author alice --utc\n"
               "  python git-commit-heatmap.py . --days 0 --compact -o all.html",
    )
    ap.add_argument("repo", nargs="?", default=".", help="仓库路径（默认当前目录）")
    ap.add_argument("-o", "--out", help="输出路径（默认 <仓库名>-commit-heatmap.html；--svg 时为 .svg）")
    ap.add_argument("--svg", action="store_true", help="输出纯 SVG 文件而非 HTML 页面")
    ap.add_argument("-d", "--days", type=int, default=0,
                    help="只统计最近 N 天（默认 0 = 全部历史）")
    ap.add_argument("--author", help="只统计指定作者（传给 git log --author）")
    ap.add_argument("--rev", default="HEAD", help="统计的 revision（默认 HEAD）")
    ap.add_argument("--no-merges", action="store_true", help="排除合并提交")
    ap.add_argument("--utc", action="store_true", help="按 UTC 而非本地时区")
    ap.add_argument("--compact", action="store_true", help="跳过没有提交的日期")
    ap.add_argument("--title", help="图表标题（默认使用仓库目录名）")
    ap.add_argument("--open", action="store_true", help="生成后用浏览器打开")
    args = ap.parse_args()

    repo = Path(args.repo).expanduser().resolve()
    if not repo.is_dir():
        fail(f"路径不存在或不是目录: {repo}")
    if not is_git_repo(repo):
        fail(f"不是 Git 仓库: {repo}")
    if args.days < 0:
        fail("--days 不能为负数")

    stamps = load_timestamps(repo, args.rev, args.author, args.no_merges)
    if not stamps:
        fail("没有找到提交（检查 --rev / --author 过滤条件）")

    tz = timezone.utc if args.utc else None
    points = [datetime.fromtimestamp(ts, tz) for ts in stamps]
    now = datetime.now(tz)

    if args.days > 0:
        range_start = now.date() - timedelta(days=args.days - 1)
        range_end = now.date()
        points = [d for d in points if d.date() >= range_start]
        if not points:
            fail(f"最近 {args.days} 天没有提交，试试 --days 0 统计全部历史")
    else:
        points.sort()
        range_start = points[0].date()
        range_end = points[-1].date()

    day_hour: Counter = Counter((d.date(), d.hour) for d in points)
    day_totals: Counter = Counter(d.date() for d in points)
    hour_totals = [0] * 24
    for d in points:
        hour_totals[d.hour] += 1

    days = [range_start + timedelta(days=i) for i in range((range_end - range_start).days + 1)]
    auto_compact = False
    if not args.compact and len(days) > 730:
        days = sorted(day_totals)
        auto_compact = True

    total = len(points)
    cell, gap, day_font, left = pick_metrics(len(days))
    title = args.title or repo.name
    page_title = f"{title} 提交时间分布"
    svg, width, height = build_svg(
        title=page_title,
        range_start=range_start,
        range_end=range_end,
        days=days,
        cell=cell,
        gap=gap,
        day_font=day_font,
        left=left,
        day_hour=day_hour,
        day_totals=day_totals,
        hour_totals=hour_totals,
        total=total,
        author=args.author,
        utc=args.utc,
        compact=args.compact or auto_compact,
    )

    ext = "svg" if args.svg else "html"
    out = Path(args.out).expanduser() if args.out else Path.cwd() / f"{repo.name}-commit-heatmap.{ext}"
    out = out.resolve()
    if not args.svg and out.suffix.lower() == ".svg":
        print("提示: 当前默认输出 HTML 页面；需要纯 SVG 请加 --svg")
    out.parent.mkdir(parents=True, exist_ok=True)
    content = svg if args.svg else build_html(svg, title=page_title)
    out.write_text(content, encoding="utf-8")

    peak_day, peak_day_n = day_totals.most_common(1)[0]
    peak_hour = max(range(24), key=lambda h: hour_totals[h])
    print(f"仓库: {repo}")
    print(f"范围: {range_start} → {range_end}（{len(days)} 行）")
    print(f"提交: {total} · 峰值日 {peak_day}（{peak_day_n}）· 峰值时段 {peak_hour:02d}:00（{hour_totals[peak_hour]}）")
    if auto_compact:
        print("提示: 历史跨度超过 730 天，已自动跳过无提交的日期（--compact）")
    fmt = "SVG" if args.svg else "HTML"
    print(f"输出: {out}（{width}×{height}，{fmt}）")

    if args.open:
        webbrowser.open(out.as_uri())


if __name__ == "__main__":
    main()
