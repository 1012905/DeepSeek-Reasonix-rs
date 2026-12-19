// MSYS/Git-Bash `tar` and `unzip` parse a Windows path's drive letter as an rsh
// host and die with "Cannot connect to C: resolve failed", so an archive path
// has to reach them in POSIX form. Outside Git Bash there is no `cygpath` and
// nothing to translate, so the path is returned untouched.
import { spawnSync } from "node:child_process";

const probed = { value: null };

/** Whether this machine has `cygpath`, i.e. whether an MSYS tool is in play. */
export function hasCygpath() {
  if (probed.value === null) {
    probed.value = spawnSync("cygpath", ["--version"], { encoding: "utf8" }).status === 0;
  }
  return probed.value;
}

/** One path in the form MSYS archive tools accept. */
export function msysPath(where) {
  if (!hasCygpath()) return where;
  const out = spawnSync("cygpath", ["-u", where], { encoding: "utf8" }).stdout;
  const translated = out ? out.trim() : "";
  // A failed translation must not silently hand back a path the tool rejects.
  return translated === "" ? where : translated;
}
