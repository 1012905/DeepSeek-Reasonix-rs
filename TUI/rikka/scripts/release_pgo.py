#!/usr/bin/env python3
"""两遍 PGO 出包：插桩构建 -> 训练 -> 合并 profile -> 按 profile 重编

用法：python scripts/release_pgo.py [--target <triple>] [--package agent-tui] [--no-train]

产物落在 `target/<triple>/release/`，与 release workflow 发布的一致
（Windows MSVC 追加 `+crt-static`，其余沿用调用方已有的 RUSTFLAGS）
训练负载默认走无头入口：`agent-tui --smoke`、`media-lab --bench`、`render-gallery --bench`
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PGO_DIR = ROOT / "target" / "pgo"

# 无头训练负载：(可执行文件名, 参数)。任一步失败只告警，profile 少几段仍可用
TRAINING = [
    ("agent-tui", ["--smoke"]),
    ("media-lab", ["--bench"]),
    ("render-gallery", ["--bench"]),
]


def run(cmd: list[str], env: dict[str, str] | None = None) -> None:
    print(f"+ {' '.join(cmd)}", flush=True)
    subprocess.run(cmd, cwd=ROOT, env=env, check=True)


def capture(cmd: list[str]) -> str:
    return subprocess.run(
        cmd, cwd=ROOT, check=True, capture_output=True, text=True
    ).stdout.strip()


def host_triple() -> str:
    for line in capture(["rustc", "-vV"]).splitlines():
        if line.startswith("host: "):
            return line[len("host: ") :]
    raise SystemExit("cannot determine host triple from `rustc -vV`")


def llvm_profdata() -> str:
    """优先用 rustup 自带的 llvm-tools，找不到再退到 PATH"""
    exe = "llvm-profdata.exe" if os.name == "nt" else "llvm-profdata"
    sysroot = Path(capture(["rustc", "--print", "sysroot"]))
    bundled = sysroot / "lib" / "rustlib" / host_triple() / "bin" / exe
    if bundled.is_file():
        return str(bundled)
    found = shutil.which(exe)
    if found:
        return found
    raise SystemExit(
        f"{exe} not found; run `rustup component add llvm-tools` first"
    )


def rustflags(extra: list[str]) -> str:
    """在调用方已有的 RUSTFLAGS 上追加，保留 CI 矩阵里的目标特性"""
    base = os.environ.get("RUSTFLAGS", "").strip()
    return " ".join(part for part in [base, *extra] if part)


def base_flags(target: str) -> list[str]:
    return ["-C", "target-feature=+crt-static"] if "windows-msvc" in target else []


def build(target: str, package: str, flags: list[str], bins: bool) -> None:
    env = dict(os.environ, RUSTFLAGS=rustflags(flags))
    scope = ["--bins"] if bins else ["--bin", package]
    run(
        [
            "cargo",
            "build",
            "--release",
            "--locked",
            "-p",
            package,
            "--target",
            target,
            *scope,
        ],
        env=env,
    )


def clean_profraw() -> None:
    if PGO_DIR.is_dir():
        shutil.rmtree(PGO_DIR)
    PGO_DIR.mkdir(parents=True)


def train(target: str) -> int:
    release = ROOT / "target" / target / "release"
    env = dict(
        os.environ,
        LLVM_PROFILE_FILE=str(PGO_DIR / "default_%p.profraw").replace("\\", "/"),
    )
    ran = 0
    for name, args in TRAINING:
        exe = release / (f"{name}.exe" if os.name == "nt" else name)
        if not exe.is_file():
            print(f"- skip {name}: {exe} not built", flush=True)
            continue
        print(f"+ {' '.join([exe.name, *args])}", flush=True)
        result = subprocess.run([str(exe), *args], cwd=ROOT, env=env)
        if result.returncode != 0:
            print(f"- {name} exited {result.returncode}; profile keeps the rest", flush=True)
            continue
        ran += 1
    return ran


def merge(profdata: str) -> Path:
    raw = sorted(PGO_DIR.glob("*.profraw"))
    if not raw:
        raise SystemExit("no .profraw produced; nothing to feed the optimizer")
    merged = PGO_DIR / "merged.profdata"
    run([profdata, "merge", "-o", str(merged), *map(str, raw)])
    print(f"merged {len(raw)} profile(s), {merged.stat().st_size} bytes", flush=True)
    return merged


def binary(target: str, package: str) -> Path:
    name = f"{package}.exe" if os.name == "nt" else package
    return ROOT / "target" / target / "release" / name


def main() -> int:
    parser = argparse.ArgumentParser(description="two-pass PGO release build")
    parser.add_argument("--target", default=host_triple(), help="cargo target triple")
    parser.add_argument("--package", default="agent-tui", help="cargo package to build")
    parser.add_argument("--no-train", action="store_true", help="instrument only, skip training")
    args = parser.parse_args()

    profdata = llvm_profdata()
    clean_profraw()
    print(f"target {args.target}\nprofdata {profdata}", flush=True)

    build(
        args.target,
        args.package,
        [
            *base_flags(args.target),
            "-C",
            f"profile-generate={PGO_DIR.as_posix()}",
            "-Cllvm-args=-pgo-warn-missing-function",
        ],
        bins=True,
    )
    if args.no_train:
        return 0

    ran = train(args.target)
    print(f"trained {ran} workload(s)", flush=True)
    merged = merge(profdata)

    # 只编发版真正要发的 bin：训练用的 lab 不进最终产物，也就不会带出
    # “no profile data”那一片 noise
    build(
        args.target,
        args.package,
        [
            *base_flags(args.target),
            "-C",
            f"profile-use={merged.as_posix()}",
            "-Cllvm-args=-pgo-warn-missing-function",
        ],
        bins=False,
    )

    artifact = binary(args.target, args.package)
    print(f"\n{artifact} {artifact.stat().st_size} bytes", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
