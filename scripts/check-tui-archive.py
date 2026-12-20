#!/usr/bin/env python3
"""Assert what a terminal release archive actually holds, from inside it.

The release page is not where a user reads the instructions; they have the
archive. Two things therefore have to be true of the bytes that were written, and
only the runner that wrote them can say so: the launchable binary sits at the root
beside `startup.toml`, and the usage file travels with it. The profile has to be a
sibling of the binary because `${RIKKA_TUI_EXE_DIR}` resolves to the binary's own
directory, so an archive missing either is a product that cannot pick a kernel.

This runs on the build leg rather than in a Node unit test because MSYS `tar` reads
a Windows path's drive letter as an archive host (`Cannot connect to C: resolve
failed`) and Win32 Info-ZIP has no `zip -y`, so the read-back here is CI evidence.
"""

import sys
import tarfile
import zipfile

# One entry per shipped adapter route, at the path `startup.toml` asks for.
ADAPTERS = {
    "windows": [
        "adapters/acp2rsjp/acp2rsjp.exe",
        "adapters/reasonix/reasonix-adapter.exe",
        "adapters/opencode/main.js",
    ],
    "linux": [
        "adapters/acp2rsjp/acp2rsjp",
        "adapters/reasonix/reasonix-adapter",
        "adapters/opencode/main.js",
    ],
}
ROOT_FILES = ["startup.toml", "TUI_QUICKSTART.md", "LICENSE"]


def main() -> int:
    if len(sys.argv) != 3:
        return fail("usage: check-tui-archive.py <archive> <windows|linux>")
    archive, family = sys.argv[1], sys.argv[2]
    if family not in ADAPTERS:
        return fail(f"unknown target family: {family}")
    names = list_entries(archive)
    binary = "rikka-tui.exe" if family == "windows" else "rikka-tui"
    wanted = [binary, *ROOT_FILES, *ADAPTERS[family]]
    missing = [name for name in wanted if name not in names]
    if missing:
        return fail(f"{archive}: missing at the expected path: {', '.join(missing)}")
    profiles = [n for n in names if n.startswith("adapters/acp2rsjp/profiles/")]
    if not profiles:
        return fail(f"{archive}: acp2rsjp ships no profiles, so /kernel lists nothing")
    print(f"{archive}: {len(names)} entries, holds {' and '.join(wanted)} plus {len(profiles)} profiles")
    return 0


def list_entries(archive: str) -> set:
    if archive.endswith(".zip"):
        with zipfile.ZipFile(archive) as zf:
            return set(zf.namelist())
    with tarfile.open(archive, "r:gz") as tar:
        return {member.name for member in tar.getmembers()}


def fail(message: str) -> int:
    print(message, file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
