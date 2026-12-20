#!/usr/bin/env python3
"""Assemble one terminal-frontend release archive from built artifacts.

The layout follows the recipe the imported tree ships for itself
(TUI/rikka/.github/workflows/release.yml): the agent binary beside the three
adapters, its licences and its startup file. This is the same contents without
the upstream PGO pass, so an asset here is a plain release build of the tagged
source. A missing input is a hard failure: a partial archive named after a
release would claim a product that cannot start.
"""

import argparse
import hashlib
import os
import shutil
import sys
import tarfile
import zipfile

ROOT = os.path.join("TUI", "rikka")
# What the archive is named and what the launchable binary is called inside it.
# The crate and its cargo output stay `agent-tui`, so staging is the rename point.
PREFIX = "RikkaTUI"
BINARY = "rikka-tui"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--target", required=True, help="cargo target triple")
    ap.add_argument("--version", required=True, help="release version, without the tag prefix")
    ap.add_argument("--out", default="dist", help="directory to write the archive into")
    args = ap.parse_args()

    windows = "windows" in args.target
    exe = ".exe" if windows else ""
    built = os.path.join(ROOT, "target", args.target, "release")
    acp = os.path.join(ROOT, "adapters", "acp2rsjp", "target", args.target, "release")
    rx = os.path.join(ROOT, "adapters", "reasonix-adapter", "target", args.target, "release")
    oc = os.path.join(ROOT, "adapters", "opencode-adapter")

    stage = os.path.join(args.out, "stage")
    shutil.rmtree(stage, ignore_errors=True)
    os.makedirs(os.path.join(stage, "adapters", "acp2rsjp"), exist_ok=True)
    os.makedirs(os.path.join(stage, "adapters", "reasonix"), exist_ok=True)
    os.makedirs(os.path.join(stage, "adapters", "opencode"), exist_ok=True)

    single = [
        (os.path.join(built, "agent-tui" + exe), os.path.join(stage, BINARY + exe)),
        (os.path.join(acp, "acp2rsjp" + exe), os.path.join(stage, "adapters", "acp2rsjp")),
        (os.path.join(rx, "reasonix-adapter" + exe), os.path.join(stage, "adapters", "reasonix")),
        (os.path.join(ROOT, "LICENSE"), stage),
        (os.path.join(ROOT, "THIRD_PARTY_LICENSES.md"), stage),
        (os.path.join(ROOT, "startup.toml"), stage),
        # Written here, not under TUI/rikka: that tree is an upstream snapshot
        # with a byte-identity policy, so release prose lives in this repo's docs.
        # Relative like every other input, so the working directory stays the one
        # root.
        ("docs/TUI_QUICKSTART.md", stage),
        (os.path.join(oc, "package.json"), os.path.join(stage, "adapters", "opencode")),
    ]
    for src, into in single:
        require(src)
        shutil.copy2(src, into)

    tree = [
        # `profiles` is adapter source, never a cargo output, so not under `acp`.
        (os.path.join(ROOT, "adapters", "acp2rsjp", "profiles"), os.path.join(stage, "adapters", "acp2rsjp", "profiles")),
        (os.path.join(oc, "dist"), os.path.join(stage, "adapters", "opencode")),
        (os.path.join(oc, "node_modules"), os.path.join(stage, "adapters", "opencode")),
    ]
    for src, into in tree:
        require(src)
        shutil.copytree(src, into, dirs_exist_ok=True)

    for base, _dirs, files in os.walk(os.path.join(stage, "adapters", "opencode")):
        for name in files:
            if name.endswith(".js.map"):
                os.remove(os.path.join(base, name))

    os.makedirs(args.out, exist_ok=True)
    if windows:
        archive = os.path.join(args.out, f"{PREFIX}-{args.version}-{args.target}.zip")
        write_zip(archive, stage)
    else:
        archive = os.path.join(args.out, f"{PREFIX}-{args.version}-{args.target}.tar.gz")
        with tarfile.open(archive, "w:gz") as tar:
            for name in sorted(os.listdir(stage)):
                tar.add(os.path.join(stage, name), arcname=name)
    shutil.rmtree(stage)

    digest = sha256_file(archive)
    sidecar = archive + ".sha256"
    with open(sidecar, "w", encoding="ascii", newline="\n") as handle:
        handle.write(f"{digest}  {os.path.basename(archive)}\n")
    print(f"archive={os.path.basename(archive)} bytes={os.path.getsize(archive)} sha256={digest}")
    return 0


def require(path: str) -> None:
    if not os.path.exists(path):
        sys.exit(f"missing build input: {path}")


def sha256_file(path: str) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def write_zip(archive: str, stage: str) -> None:
    with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for base, _dirs, files in os.walk(stage):
            for name in sorted(files):
                full = os.path.join(base, name)
                zf.write(full, os.path.relpath(full, stage))


if __name__ == "__main__":
    raise SystemExit(main())
