# Reasonix site — design decisions

Status: applies to the `website` branch of `1012905/DeepSeek-Reasonix-rs`, published at
<https://1012905.github.io/DeepSeek-Reasonix-rs/>. This note records what the site is trying to do,
how it is built, what was borrowed from which real site, and what is still weak.

This is a **continuation** of the upstream Reasonix site (Astro 7 project from the upstream
`website` branch, MIT), not a new brand. The product source in this repository is GPL-3.0-only; the
site's own code keeps the upstream MIT terms. The site never claims to be an official upstream
release or an upstream endorsement.

## 1. Design goals

1. **Answer "what is this" above the fold** — one sentence, then a real install command for the
   visitor's OS. No hero carousel, no signup.
2. **Prove it is a product, not a landing page for a product** — real screenshots from the
   repository's Playwright baselines, real release assets, real version numbers.
3. **Be honest about the fork** — 0.9.0 is the last release containing the Go kernel, 0.10.0 is the
   pure-Rust line and is not released. Upstream 1.x is linked, not hidden.
4. **Stay in the Reasonix lineage** — same wordmark, Inter + JetBrains Mono, blue→violet accent,
   light/dark via `data-theme`, terminal-flavoured microcopy (`$` kickers). A visitor arriving from
   `the upstream marketing domain` should recognise the family immediately.
5. **Work without JavaScript for reading** — every page is statically rendered; JS only adds copy
   feedback, tab switching, theme persistence, mobile navigation and reveal motion.

Non-goals: accounts, pricing, community forum, telemetry, any call to an upstream service. Those
routes existed upstream and were removed rather than restyled.

## 2. Information architecture

| Path | Purpose | Language pair |
| --- | --- | --- |
| `/` | Landing page: value prop, install, four surfaces, capability grid, screenshots, versions, lineage, Star History | `/zh/` |
| `/docs/` | Doc index generated from `docs/*.md` | `/zh/docs/` |
| `/docs/guide/` … `/docs/migrating/` | Six rendered guides (GUIDE, CLI, ACP, EXTENSIONS, CONFIG_PATHS, MIGRATING) | `/zh/docs/…` |
| `/changelog/` | Index of the 0.x line only; 2.x is an archive link to upstream | `/zh/changelog/` |
| `/changelog/v0.9.0/` … | One page per release note in `release-notes/studio/` (0.x only) | `/zh/changelog/…` |
| `/404.html` | Static 404 with links home / docs / changelog | shares layout |

Language is **path-based** (`/` vs `/zh/`), not a cookie or a client-side guess. Every page carries
`<html lang>` (`en` / `zh-CN`), a self `canonical`, an `hreflang` alternate, and a visible link in the
header that preserves the current path and `#hash`. This is a deliberate change from the upstream
localStorage switch: links are shareable, crawlable, and work with JS off.

Landing-page order is fixed and intentional:

1. eyebrow (open source · GPL-3.0-only · local)
2. H1 value proposition
3. install panel — macOS / Linux / Windows tabs, copy button, per-OS caveats
4. four surfaces — Desktop (Studio) / Terminal / Browser (`reasonix web`) / Editor (ACP)
5. capability differences — cache-aware context, permission levels, checkpoints, MCP, extension
   protocol, bring-your-own model key
6. real screenshots — five win32 baselines with captions
7. versions — 0.9.0 today, 0.10.0 pure Rust, 1.x upstream maintenance
8. lineage — where this site sits, licence boundary
9. Star History — external link, no embedded chart script
10. footer — GPL product / MIT site attribution, upstream repo, star history

## 3. Grid and spacing

- Content width: `max-width: 1180px`, page gutters `40px` desktop, `24px` under 760px.
- Reading measure: `640px` for hero subcopy, `680px` for centred section heads, `720px` for prose
  in the lineage block. Docs prose is capped near `72ch`.
- Column model: 12-column mental grid; real layouts use CSS grid with two equal tracks
  (`repeat(2, minmax(0, 1fr))`) for feature cards and four equal tracks on wide screens for
  surfaces, collapsing to one column at 860px and 640px respectively.
- Spacing scale (the only values used for vertical rhythm): `4, 8, 12, 18, 26, 40, 56, 84, 118`.
  Section top padding is `118px`; a `.divider + section` gets `52px` so divided sections do not
  double-space. Section head to content is `56px`.
- Card interior: `24–28px` padding, `13px` radius (`9px` for small chips), one hairline border
  (`--line`) and at most `--shadow-2` on the install panel.

## 4. Type scale

Fonts: **Inter Variable** (sans), **JetBrains Mono Variable** (mono), both self-hosted through
`@fontsource-variable` — no Google Fonts, no external CDN. Chinese falls back to PingFang SC /
Microsoft YaHei. `font-feature-settings: "cv11", "ss01"` for the single-storey `a` used upstream.

| Role | Size | Line height | Tracking |
| --- | --- | --- | --- |
| Hero H1 | `clamp(44px, 4.9vw, 68px)` | 1.06 | −0.035em |
| Hero H1 (zh) | `clamp(38px, 4.6vw, 62px)` | 1.24 | 0 |
| Section H2 | `clamp(32px, 3.8vw, 48px)` | 1.12 | −0.02em |
| Lead paragraph | 17.5px | 1.62 | 0 |
| Section intro | 17px | 1.65 | 0 |
| Card body | 14–15px | 1.6 | 0 |
| Kicker / eyebrow | 13.5px mono | 1.4 | 0.02em |
| Meta, captions | 12–12.5px mono | 1.4 | 0.01em |

Only two weights in practice: 600 for headings and emphasis, 400/500 for body. Numbers in the
version table use tabular figures.

## 5. Colour tokens and measured contrast

Tokens live in `src/styles/global.css`; this fork adds one override (light `--ink-3`) in
`src/styles/site.css`. Accent ramp retained from upstream: `#4f9dff` → `#7a6bff` → `#c46bff`.

| Token | Light | Dark |
| --- | --- | --- |
| `--bg` | `#ffffff` | `oklch(0.19 0.006 260)` |
| `--bg-soft` | `oklch(0.976 0.0025 247)` | `oklch(0.225 0.008 260)` |
| `--card` | `#ffffff` | `oklch(0.222 0.008 260)` |
| `--ink` | `oklch(0.21 0.006 260)` | `oklch(0.93 0.004 260)` |
| `--ink-2` | `oklch(0.45 0.008 260)` | `oklch(0.78 0.008 260)` |
| `--ink-3` | `oklch(0.53 0.008 260)` (fork; upstream 0.6) | `oklch(0.63 0.008 260)` |
| `--line` | `oklch(0.905 0.004 247)` | `oklch(0.31 0.008 260)` |
| `--accent` | `oklch(0.55 0.17 257)` | `oklch(0.66 0.16 257)` |

Measured with the real computed colours in `scripts/screenshots.mjs` (WCAG 2.x relative
luminance, foreground against the body background):

| Sample | Dark | Light |
| --- | --- | --- |
| body text (`--ink`) | 15.02:1 | 17.75:1 |
| subcopy (`--ink-2`) | 9.18:1 | 7.46:1 |
| feature body | 9.18:1 | 7.46:1 |
| muted (`--ink-3`) | 5.26:1 | 5.27:1 |
| nav links | 9.18:1 | 7.46:1 |

All sampled pairs clear WCAG AA for normal text (4.5:1). The light `--ink-3` started at 3.96:1
upstream and was darkened to 0.53 to reach 5.27:1. Non-text UI (borders, chips) is decorative and
never the only signal. Focus rings use the accent colour with a 3px offset ring, not colour alone.

## 6. Motion

- Principles: motion explains state change, never decorates an idle page. One axis per element
  (opacity + ≤10px vertical), no parallax, no autoplay video, no looping marquee on the landing page.
- Entrance: `.reveal` fades from `opacity: 0` and `translateY(10px)` over `0.45s` with
  `cubic-bezier(0.22, 1, 0.36, 1)`, staggered by `--d` (≤0.18s). It runs once, on intersection.
- Hover: cards lift `2px` and change border colour; buttons change background only.
- `prefers-reduced-motion: reduce`: `html { scroll-behavior: auto }`, all animation/transition
  durations collapse to `0.001ms`, and `.reveal` is only animated under
  `prefers-reduced-motion: no-preference`, so reduced-motion users see final positions with no
  transform. Verified by `npm run check:interact`.
- The old scripted terminal animation was removed: it displayed invented timings and checkpoint
  numbers, which conflicts with the "no made-up numbers" rule. Real screenshots carry the proof
  instead.

## 7. What was borrowed, from whom, and why it fits

Baseline: the upstream `website` branch snapshot (`site/` at upstream commit `a150cdd5`). The live
`https://the upstream marketing domain/` was fetched by the research sub-agent through its fetch backend, but local DNS
for `the upstream marketing domain` does not resolve from this machine, so the source snapshot — not the live DOM — is
the authoritative baseline here. No upstream copy was invented.

| Source | Borrowed | Not borrowed | Why it fits Reasonix |
| --- | --- | --- | --- |
| Upstream `the upstream marketing domain` snapshot | Brand wordmark and SVG assets, H1 sentence, Inter + JetBrains Mono, blue→violet accent, `data-theme` light/dark, `$` kicker, honesty about versions | Account, login, community, skills, remote routes and their components/data | Continuation, not a rebrand: a visitor from the upstream site must land in the same visual family. The removed routes all depended on upstream workers/identity. |
| [zed.dev](https://zed.dev) | The idea that credibility comes from a real plan → edit → test → checkpoint trace, framed as product UI | The dense multi-panel hero mockup (Rust file + git + agent thread + comments) | Reasonix's differentiator is the same loop. We cannot ship a fabricated trace, so the loop is shown with real screenshots in section 6 instead of an invented animation. |
| [bun.sh](https://bun.sh) | Install command as the above-fold visual anchor, OS tabs, visible copy button; claims carry caveats instead of decorative benchmarks | Four benchmark blocks and speed charts | The product has no benchmark suite to cite, so the page states what is verifiable (asset list, signing status, kernel line) and omits performance numbers entirely. |
| [tauri.app](https://tauri.app) | Tabs inside one command block (shell/PM there, OS here); command text as the artefact | Thin four-card feature row that delegates substance to docs | Reasonix ships per-OS binaries with different caveats (no Intel mac, no arm64 Linux, unsigned Windows installer); tabs are the honest way to show that. Our cards carry their own command or number. |
| [astro.build](https://astro.build) | Category tabs over a gallery of real screenshots in app/browser chrome; attributed numbers | Merch tile, theme marketplace, ecosystem breadth | Five win32 screenshots exist in-repo; a captioned gallery with truthful labels maps directly onto them without inventing UI states. |

Explicitly rejected patterns: logo walls we cannot substantiate, testimonial quotes, user counts,
"trusted by" rows, fake changelog entries, and any embedded third-party chart. Star History is a
plain external link, so no third-party script loads on our origin.

## 8. Assets and evidence

- Brand: `site/public/logo.svg`, `favicon.svg`, `og.png` copied from the upstream `website` branch
  (MIT), attribution kept in `site/README.md` and the footer.
- Product screenshots: `site/public/screenshots/{shell-dark,shell-light,shell-bg-pack-dark,
  preferences-dark,preferences-light}.png`, copied from
  `desktop-tauri/e2e/shell.shot.ts-snapshots/win32` (Playwright baselines, 1280×720). Test hooks
  were not modified. Every screenshot is `loading="lazy"` with explicit width/height to avoid CLS.
- Docs and changelog: rendered at build time from `docs/*.md` and `release-notes/studio/*.md`
  (`scripts/build-content.mjs`, `marked`). Only 0.x notes are published; 2.x is an archive link.

## 9. Verification (what was actually run)

- `npm test` → unit tests + `astro build` (27 pages) + `scripts/verify-site.mjs`
  (title/lang/alt/link integrity/base prefixes/doc-changelog pairs/sitemap/robots/required sections/404).
- `npm run shots` → 390 / 768 / 1440 in both themes, horizontal overflow `0px` at every width,
  contrast table above all AA.
- `npm run check:interact` → first Tab focusable, visible focus ring, copy success state, install tab
  switching + arrow-key wrap, mobile menu open/Escape close, no overflow at 390, reduced-motion
  behaviour.
- Not run: Lighthouse, axe, Safari/Firefox visual pass, real screen-reader session. The claims above
  are limited to what these scripts measured.

## 10. Known weak points

- The live `the upstream marketing domain` could not be fetched from this machine (DNS), so "same tone as upstream" is
  argued from the source snapshot, not a side-by-side of the live site.
- The four-surface cards still use the upstream CSS window illustrations; only the screenshot
  gallery is real product imagery. This is deliberate (no fake CLI/editor screenshots exist), but it
  is the first thing a critic can call "placeholder art".
- Dark mode is verified by screenshot and computed contrast, not by a designer's eye on a calibrated
  display.
- The site ships no analytics, so "is it good" is judged by the checks above, not by behaviour data.
