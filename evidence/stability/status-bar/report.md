---
owner: @esengine
backup: "@SivanCola"
status: active
reviewed: 2026-12-08
---

# Composer status bar — acceptance evidence

- Base: `studio` @ `887fed71d` (1.0.3).
- Branch: `feat/composer-status-bar`.
- Scope: restore the thin status line under the composer input, driven by real
  runtime events and the existing usage/context ledger; five metrics, an
  eye-toggle persisted to local settings, a narrow-screen collapse, bilingual
  labels, and the covered gate set. No version bump, no tag, no release.

## What the line shows

Left to right: `tok/s` · `缓存/Cache` · `上下文/Context` · `对话轮次/Turns` ·
`本会话/This session`, with an eye button at the right to hide/show the figures.
Smaller than body text, secondary grey, `·` separators.

## Metric data sources

Every figure is derived from the existing wire pipeline; no value is hard-coded
in the Vue layer.

| Metric | Source | Rule | Empty / unknown state |
| --- | --- | --- | --- |
| `tok/s` | Streaming `Sample[]` out-window while a turn runs; trajectory `TrajRow[]` for the fallback | **Current value**: short-window live arrival rate (`useRate`, 4000 ms window). The window expires by wall clock in one step — it does not slide the last rate down through readings no arrival produced (the 2.14.0 lesson). **Fallback value**: the latest turn's average model throughput via `speedOf` — scope = rows after the last `turn_started`; rounds = `model_round` with `dur > 0`; timed rounds need `dur ≥ 0.05` and `out > 0`; the average is capped at ≤ 1000; TTFT is the latest round with `ttft > 0`. | No live reading and no qualifying timed round → `—`. |
| `缓存/Cache` | `status.sessionUsage.cacheHit` / `cacheMiss` (falls back to `status.cacheHit` / `cacheMiss`) | `hit / (hit + miss)`, rounded to a whole percent; unknown-split requests are excluded. | No usable split → `—`. |
| `上下文/Context` | `status.used`, `status.window` | `used / window`, capped at 100. | `window == 0` → the metric is omitted from the line. |
| `对话轮次/Turns` | Trajectory rows in the open session | Count of `turn_started` rows. | Empty trajectory → `0`. |
| `本会话/This session` | `status.sessionUsage.originalTotals` ledger (`sessionCost` → `ledgerBuckets`) | One bucket per currency; two currencies are **never** summed. | Nothing billed → `—`. Billed but no usable price fact → rendered as unknown, never as `0`. |

No Rust host change was required: the existing usage/context events and wire
types already carry every field the five metrics read (`cacheHit`, `cacheMiss`,
`sessionUsage`, `originalTotals`, `used`, `window`).

## Evidence screenshots

All captures boot the shell on **MockPort with no backend**; there is no API
key. The figures below are a **fixture replay snapshot** seeded in
`desktop-tauri/src/port/mock.ts` (the same ledger shape a real status channel
carries) — they are not real billing or real session usage.

| File | Viewport | Eye | Session | Figures shown | Data source |
| --- | --- | --- | --- | --- | --- |
| `shots/1440x900-status-on.png` | 1440 × 900 | On | MockPort demo session `并行会话演示` (`DeepSeek-Reasonix` project) | `tok/s —` · `Cache 90%` · `Context 19%` · `Turns 0` · `This session CN¥0.12` | Seeded MockPort status snapshot: `used 24160 / window 128000`; `cacheHit 90 / cacheMiss 10`; `originalTotals [{ 0.12 CNY }]`. Speed `—` and `Turns 0` because this pre-send snapshot has no replayed turn and no qualifying timed round. |
| `shots/1440x900-status-off.png` | 1440 × 900 | Off | Same session | Figures hidden; the eye control stays reachable to restore the line. | Toggle persists to localStorage (`rx-status-bar`); `aria-pressed` + bilingual `aria-label`/`title`. |
| `shots/900x600-status-on.png` | 900 × 600 | On | Same session | Collapsed below 1200 px: only `Context 19%` · `This session CN¥0.12`; throughput, cache and turns are hidden (their overview panels remain the details path). | Same seeded snapshot. |
| `shots/900x600-status-off.png` | 900 × 600 | Off | Same session | Figures hidden; eye control retained. | Persisted preference. |
| `shots/1680-wide-all-metrics.png` | 1680 × 900 | On | Same session | Full five-metric row; measured pane width 1368 px. | Same seeded snapshot. |

The 900 × 600 and 1440 × 900 tiers are the required viewport bands. The
1680-wide shot is a reference that the full five-metric row renders once the
column clears the 1200 px collapse breakpoint.

## Pixel baselines

The status line is a new visible surface, so the affected shell baselines were
regenerated through the project's Playwright baseline flow
(`playwright test --update-snapshots`; no `xtask lint --update` was used to
raise any baseline).

- Pre-PR originals preserved for comparison: `old-baselines/` (five shell
  shots: `shell-dark`, `shell-light`, `shell-bg-pack-dark`,
  `narrow-shell-light`, `session-flow-light`).
- Regenerated baselines: `desktop-tauri/e2e/shell.shot.ts-snapshots/win32/`.
- The visible change is the added status row under the composer; no other
  panel layout moved.

## Gate summary (local)

- `cargo fmt --all --check`: clean (exit 0).
- `cargo clippy --workspace --all-targets -- -D warnings`: clean (exit 0).
- `cargo test -p reasonix-serve`: ok.
- `cargo run -q -p xtask -- lint`: clean — 1724 baselined findings, 250
  pending wire pairs; no baseline raised with `--update`.
- `npx vue-tsc -b --force`: clean.
- `npx vitest run`: 318 files, 2309 tests passed.
- `npx vite build`: success.
- `npx playwright test`: 17 tests ok (14 existing shell/rail shots + 3
  evidence captures).

## Test coverage (red-before, seven required points)

| Required point | Test |
| --- | --- |
| `speedOf` scope/round/timed-round/1000-cap/TTFT semantics | `src/ui/speed.test.ts` |
| Cache percentage (hit/(hit+miss), unknown excluded, `—` split) | `src/ui/statusbar.test.ts` |
| Context percentage (used/window, capped 100, `window == 0` omitted) | `src/ui/statusbar.test.ts` |
| Turn count (`turn_started` rows) | `src/ui/statusbar.test.ts` |
| Session cost — per-currency buckets, currencies not summed, unknown ≠ 0 | `src/ui/statusbar.test.ts` |
| ≤ 1200 px collapse (speed/cache/turns hidden; context + cost kept) | `src/styles/statusbar.test.ts` |
| Eye-toggle persistence (default on, localStorage, restored on reload) | `src/state/prefs.test.ts` |
| Row containment: one line, inside the card border, figures unclipped in narrow cards and with long figures | `e2e/shots/statusbar-layout.shot.ts`, `src/styles/statusbar.test.ts` |

## Notes

- Labels are bilingual in `src/i18n/msg/composer.ts`; no hard-coded Chinese
  strings in the component. Reused existing keys: `composer.cache`,
  `common.context`, `common.this_session_2`,
  `composer.view_generation_speed_details`.
- The collapse has two tiers. The viewport tier is a `@media (max-width:
  1200px)` query: the card is capped at `--column` (760px), so a 1200px
  container tier would collapse the figures on every desktop window and the
  screen is the right key at that tier.
- The card tier is a `@container conversation (max-width: 520px)` query on
  the composer card: a dock-open pane leaves a wide screen with a narrow
  card, and below 520px the full row measured two lines. Both tiers hide the
  same three figures (speed, cache, turns) and keep context and the session
  cost.
- The row is the card's last row and the card carries no bottom padding, so
  it reserves its own clearance: `margin: 8px 13px 10px` keeps every glyph
  inside the border and off the rounded corners (the flush layout measured
  0px clearance and the border pixels cut the line box).
- It is one line: `flex-wrap: nowrap` with label-first ellipsis, so long
  values degrade by truncating labels, never figures. Guarded by
  `e2e/shots/statusbar-layout.shot.ts` (measured boxes) and
  `src/styles/statusbar.test.ts` (rule contract).
- The eye button stays mounted even when the figures are hidden, so the line
  can always be restored from the composer.
