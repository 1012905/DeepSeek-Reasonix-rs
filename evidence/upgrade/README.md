# Upgrade Drill Evidence

The 0.10.0 bundle exercised in this drill is a **local unsigned
`unsigned-local-drill`** artifact built only for this Gate A verification; it must
**not** be published to the GitHub Release. Release browse link:
<https://github.com/1012905/DeepSeek-Reasonix-rs/releases?q=Reasonix+Studio>

- Drill date: 2026-12-06 (Asia/Shanghai)
- Report: [`drill-log.md`](./drill-log.md)
- Raw captures: `second-run.log` (second-round main flow), `main-flow.log`,
  `branch-missing-uninstaller.log`, `branch-user-cancel.log`, `branch-disk-full.log`
- Screenshots: `0.10.0-after-upgrade.png` (target window did not surface; see report)

Status: the second-round bootstrap run exited 0; five of six main-flow checks passed,
check 6 (imported session visible in the 0.10.0 UI) is partial — verified on disk only.
See `drill-log.md` for per-item results, defect dispositions, and unresolved deviations.
