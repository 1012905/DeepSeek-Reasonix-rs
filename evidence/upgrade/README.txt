---
owner: @esengine
backup: @SivanCola
status: active
reviewed: 2026-12-06
---
# Upgrade Drill Evidence

The 0.10.0 bundle exercised in this drill is a **local unsigned
`unsigned-local-drill`** artifact built only for this Gate A verification; it mu
st
**not** be published to the GitHub Release. Release browse link:
<https://github.com/1012905/DeepSeek-Reasonix-rs/releases?q=Reasonix+Studio>

- Drill date: 2026-12-06 (Asia/Shanghai)
- Report: [`drill-log.md`](./drill-log.md)
- Raw captures: `third-run.log` (third-round main flow + branch reruns),
  `second-run.log`, `main-flow.log`, `branch-missing-uninstaller.log`,
  `branch-user-cancel.log`, `branch-disk-full.log`
- TTY cancel gate: `branch-user-cancel-tty.log`
- Screenshots: `0.10.0-after-upgrade.png` (target window did not surface; see re
port)

Status: the third-round bootstrap run completed successfully (report
`Success`; `upgrade.log` written, backup deleted). Five of six main-flow checks
passed; check 6 (imported session visible in the 0.10.0 UI) is partial —
verified on disk only, and the machine `session list` interface does not
enumerate the imported record. The interactive cancel exit-6 path is covered by
a unit test but was not captured from the real binary in this headless
environment. See `drill-log.md` for per-item results, defect dispositions, and
unresolved deviations.
