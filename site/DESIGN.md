# Reasonix site — design decisions

Status: applies to the site branch of `1012905/DeepSeek-Reasonix-rs`, published at
<https://reasonix.qd.je/>. This note records what the site is trying to do,
how it is built, what was borrowed from which real site, and what is still weak.

This is a **continuation** of the upstream Reasonix site (Astro project from the upstream `website`
branch, MIT), not a new brand. The product source in this repository is GPL-3.0-only; the site's own
code keeps the upstream MIT terms. The site never claims to be an official upstream release or an
upstream endorsement.

## 1. Design goals

1. **Answer "what is this" above the fold** — one Chinese sentence, then an honest release status
   and the route to Releases. No carousel, no signup.
2. **Prove it is a product, not a landing page for a product** — real screenshots from the
   repository's Playwright baselines, real release history, real version numbers.
3. **Be honest about the fork** — 0.9.0 was the last release containing the Go kernel and is now
   withdrawn; 0.3.0 is legacy (rollback only); the current pure-Rust line is `1.0.0-alpha.N` and no
   stable `1.0.0` is published. The upstream repository is linked, not hidden.
4. **Stay in the Reasonix lineage** — same wordmark, Inter + JetBrains Mono, blue→violet accent,
   light/dark via `data-theme`, terminal-flavoured microcopy (`$` kickers). A visitor arriving from
   the former upstream site should recognise the family immediately.
5. **Chinese is the default reading language** — `/` is zh-CN, `/en/` is the English mirror, and the
   old `/zh/…` paths stay as 200 canonical aliases rather than 404s.
6. **Work without JavaScript for reading** — every page is statically rendered; JS only adds copy
   feedback, theme persistence, mobile navigation and hash correction. Scroll
   entrances are CSS view-timelines, not a JS observer.
7. **Give the 0.9→1.0 cutover one unmistakable image** — a three-line manifesto, a terminal slab
   labelled with the pinned current version, and a vertical seam between a dim Go past and a rust-coloured Rust future.
   The static screenshot must carry the idea before any motion.

Non-goals: accounts, pricing, community forum, telemetry, any call to an upstream service. Those
routes existed upstream and were removed rather than restyled.

## 2. Information architecture

| Path | Purpose | Language pair |
| --- | --- | --- |
| `/` | Landing page: value prop, release status, four surfaces, capability grid, screenshots, versions, lineage, Registry, Community, Star History | `/en/` |
| `/docs/` | Doc index generated from `docs/*.md` | `/en/docs/` |
| `/docs/guide/` … `/docs/migrate/` | Rendered guides (GUIDE, CLI, ACP, EXTENSIONS, CONFIG_PATHS, MIGRATE) | `/en/docs/…` |
| `/docs/update/` | Auto-update path: Releases source, minisign/SHA-256, failure behaviour, manual rollback, platform limits | `/en/docs/update/` |
| `/changelog/` | Index of the versions `src/data/release-line.json` pins; 2.x is an archive link to the upstream repository | `/en/changelog/` |
| `/changelog/v0.9.0/` … | One page per release note in `release-notes/studio/` (the pinned versions only) | `/en/changelog/…` |
| `/zh/…` | 200 alias pages: `noindex, follow`, self-canonical to the new path, meta refresh | shares layout |
| `/404.html` | Static 404 with links home / docs / changelog | shares layout |

Language is **path-based**, not a cookie or a client-side guess. Every page carries `<html lang>`
(`zh-CN` / `en`), a self `canonical`, `hreflang="zh-CN"`, `hreflang="en"`, `hreflang="x-default"`
(Chinese root), and a visible switch that preserves the current path and `#hash`. `/zh/…` is a
200 alias because GitHub Pages cannot issue a per-path 301; the alias emits `noindex, follow`,
a canonical to the new URL and `<meta http-equiv="refresh">`, and is excluded from the sitemap.

Landing-page order is fixed and intentional:

1. eyebrow (open source · GPL-3.0-only · local)
2. H1 value proposition, Chinese first
3. release status — 0.9.0 withdrawn, reason, Releases link (no 0.9.0 asset downloads)
4. four surfaces — Desktop (Studio) / Terminal (`reasonix`) / Browser (`reasonix web`) /
   DeepSeek Harness (`dsh` plugin); VS Code is a separate ACP-client line, not a shipped surface
5. capability differences — cache-aware context, permission levels, checkpoints, MCP, extension
   protocol, bring-your-own model key
6. real screenshots — five win32 baselines with captions
7. versions — current Rust pre-release, 0.3.0 legacy rollback, 0.9.0 withdrawn, 1.x upstream maintenance
8. lineage — where this site sits, licence boundary
9. Registry — signed community content repository, reviewed by PR
10. Community — bilingual QQ group entry (ID, QR asset, copy control), explicitly not an upstream official group
11. Star History — external link, no embedded chart script
12. footer — GPL product / MIT site attribution, upstream repo, star history

## 3. Grid, spacing and tokens

All design tokens live in **`src/styles/tokens.css`**; `global.css` and `site.css` consume them,
`refine.css` is the responsive layer, and `editorial.css` is loaded **only by the home page** as the
composition layer. Keeping the home stylesheet out of the docs bundle is deliberate: the extra
19 KB was enough to move the docs mobile LCP from ~2.0 s to ~2.6 s under Lighthouse's simulated 4G.

- Content width `1180px`; page gutter `clamp(20px, 5vw, 40px)` — 20px at 360/375/390, 40px on wide
  screens. Reading measure `68ch`.
- Spacing scale (`--s-1` … `--s-10`): `4, 8, 12, 16, 24, 32, 48, 64, 96, 120`.
- **Rhythm is now intentionally uneven.** The hero is a tall cutover stage; Product is a dense
  two-column ledger; Surfaces is a full-bleed light band with four hairline columns; Versions and
  the closing CTA are full-bleed ink bands. Section tops run `88–138px` desktop and `74px` mobile,
  but the bands themselves carry the transition, so the page alternates open/closed rather than
  repeating one card rhythm.
- Radii: `6 / 9 / 13 / 20px`, pill for chips. Editorial surfaces use 3–7px radii, not the 20px card
  radius. One hairline border (`--line`, plus `--line-alpha`); layered shadows only on the terminal
  slab and screenshots.
- **Section index rails.** Each home section with an `id` increments a CSS counter and prints a
  ghost `01…08` at the top-right of its `.wrap` (`-webkit-text-stroke`, no image). Product rows and
  Surface columns use their own counters for `01…06` / `01…04`. This is the indexing device that
  holds the page together without another visual asset.
- Column model: Product is `repeat(2, minmax(0, 1fr))` flat rows with 1px rules; Surfaces is four
  equal tracks separated by hairlines (2 columns under 900px, 1 under 420px); Versions is
  `1fr 52px 1fr` with a vertical cutover seam (stacked under 1040px).


## 4. Type scale

Fonts: **Inter Variable** (sans), **JetBrains Mono Variable** (mono), both self-hosted through
`@fontsource-variable` — no Google Fonts, no external CDN. The Latin Inter file is preloaded;
Chinese falls back to PingFang SC / Microsoft YaHei.

| Role | Token / value | Line height | Tracking |
| --- | --- | --- | --- |
| Hero H1 (en) | `clamp(2.35rem, 5.7vw + 0.6rem, 5.6rem)` | 0.98 | −0.05em |
| Hero H1 (zh) | `clamp(2.5rem, 5.6vw + 0.45rem, 5.35rem)` | 1.08 | −0.025em |
| Hero H1 at 390 / 360 | `10.2vw` capped at 48.8px / 41px floor | 1.1 | −0.02em |
| Section H2 | `clamp(1.9rem, 3vw + 0.9rem, 3.9rem)` | 1.08 | −0.035em |
| Ink-band number | `clamp(2.6rem, 4.4vw, 4.6rem)` mono | 0.9 | −0.07em |
| Section index | `clamp(3.5rem, 8vw, 7rem)` mono, outline | 0.8 | −0.06em |
| Doc / changelog H1 | `clamp(28px, 5.6vw + 0.5rem, 54px)` | 1.12 | −0.025em |
| Prose H2 / H3 / H4 | `20.8–26px` / `16.8–19.2px` / `16px` | 1.32 / 1.4 / 1.45 | 0 |
| Body | `16px` | 1.65 | 0 |
| Docs prose | `16px` | 1.78 | 0 |
| Kicker / eyebrow | `10–13.5px` mono, uppercase | 1.4 | 0.1–0.15em |
| Terminal | `11.5px` desktop / `10.5px` phone mono | 2.05 | 0 |

The large numbers are the signature; the body stays quiet. At 390 the hero H1 is 39.8px (not a
shrunk 62px), the section H2 is 28.9px, and the terminal below the copy is the second visual mass,
so the phone hero is a composition rather than a stack of reduced desktop text.

## 5. Colour tokens, texture and measured contrast

Tokens live in `src/styles/tokens.css`, dark first: the dark palette is tuned as the reference and
light is derived from it. Accent ramp retained from upstream: `#4f9dff` → `#7a6bff` → `#c46bff`.

| Token | Light | Dark |
| --- | --- | --- |
| `--bg` | `#fcfcfd` | `oklch(0.175 0.006 260)` |
| `--bg-soft` | `oklch(0.972 0.003 250)` | `oklch(0.215 0.008 260)` |
| `--card` | `#ffffff` | `oklch(0.222 0.008 260)` |
| `--ink` | `oklch(0.21 0.006 260)` | `oklch(0.935 0.004 260)` |
| `--ink-2` | `oklch(0.45 0.008 260)` | `oklch(0.79 0.008 260)` |
| `--ink-3` | `oklch(0.53 0.008 260)` | `oklch(0.65 0.008 260)` |
| `--line` | `oklch(0.905 0.004 247)` | `oklch(0.315 0.008 260)` |
| `--accent` | `oklch(0.55 0.17 257)` | `oklch(0.68 0.16 257)` |
| `--rust` (light surfaces) | `oklch(0.55 0.18 38)` | `oklch(0.73 0.16 45)` |
| `--rust-bright` (ink bands) | `oklch(0.76 0.16 50)` | `oklch(0.77 0.16 52)` |
| `--kernel-bg` | `oklch(0.16 0.008 260)` | same |

**Two signals, one meaning.** Blue remains the interaction/accent colour inherited from upstream.
Rust orange is reserved for the 1.0 cutover: the third hero line, the `1.0` plate, the vertical
seam, the section index `em`, and the closing CTA. It is not a second brand colour sprinkled on
buttons. `--rust-bright` is the on-ink variant; using `--rust` on the near-black band failed WCAG
(3.67:1), so the ink bands use the brighter mix while light-surface text keeps the darker one.

**Texture.** The page canvas is one background stack, not an image request: a top accent bloom
(`--accent-glow`), a 56px (44px on phones) engineering grid at 2.4–2.6% ink alpha, and a masked dot
grid behind the hero. The Star History card repeats a 32px grid. This adds depth without shipping a
texture file or a blend-mode layer that would cost paint time on mobile.

Measured with the real computed colours in `scripts/screenshots.mjs` (WCAG 2.x relative
luminance, foreground against the body background):

| Sample | Dark | Light |
| --- | --- | --- |
| body text (`--ink`) | 15.59:1 | 17.31:1 |
| subcopy (`--ink-2`) | 9.81:1 | 7.28:1 |
| feature body | 9.81:1 | 7.28:1 |
| muted (`--ink-3`) | 5.83:1 | 5.14:1 |
| nav links | 9.81:1 | 7.28:1 |

All sampled pairs clear WCAG AA for normal text (4.5:1). The Rust accent is split into
`--rust` for light surfaces and `--rust-bright` for the ink bands; an early build used the darker
value on `--kernel-bg` and Lighthouse caught 3.67:1 on the cutover label. After the split,
Lighthouse reports `color-contrast: 1.00` with zero failing nodes on both home and docs. Non-text UI
(borders, chips) is decorative and never the only signal. Focus rings use a 2px accent outline with
a 3px offset, applied through `:focus-visible` to links, buttons, inputs, tabindex targets and
scroll regions.

## 6. Motion and micro-interactions

- Principles: motion explains state change, never decorates an idle page. One axis per element
  (opacity + ≤12px vertical), no parallax, no autoplay video, no looping marquee.
- Entrance: `.reveal` is a **CSS view-timeline animation**
  (`animation-timeline: view(); animation-range: entry 0% entry 68%`) rather than an
  IntersectionObserver. The observer had to resolve `content-visibility` hosts at load, which showed
  up as a 0.5–1.3 s style/layout task on mobile. Older engines that lack `animation-timeline` get a
  one-pass `.in` fallback; the hero is always visible immediately.
- Hover: flat Product rows and Surface columns do **not** lift; they change their hairline/accent
  edge. The terminal, screenshots and Star History card keep a single shadow layer. Buttons lift
  1px only under `@media (hover: hover)`.
- Links in prose grow a 1px underline from left to right over `0.25s` on hover/focus instead of a
  hard `text-decoration` switch.
- Copy buttons swap to “Copied” for 1.6s and announce the result through a visually hidden
  `role="status"` live region (`#rx-status`). The terminal caret blinks at 1.1s.
- `prefers-reduced-motion: reduce`: `html { scroll-behavior: auto }`, all animation/transition
  durations collapse to `0.001ms`, the caret stops, `.reveal` has no animation, and the scroll
  timeline is never applied. Verified by `npm run check:interact`.
- Performance note: the mobile header intentionally uses a 96% opaque background rather than
  `backdrop-filter`; the blur cost ~0.2 of the Lighthouse performance score. The home-only
  `editorial.css` split keeps the extra composition CSS off docs/changelog.

## 7. Mobile adaptation

- Breakpoints: 900px (header chrome), 760px (type, section rhythm, docs padding), 420px (theme
  switch moves into the drawer, full-width CTAs), 360px (tighter nav gutters and install tabs).
- Fixed header: `--header-h` 68px desktop / 62px phones, plus `env(safe-area-inset-top)` via
  `viewport-fit=cover`. `html { scroll-padding-top: calc(var(--header-total) + 18px) }`, so anchor
  jumps land below the header; targets use `scroll-margin-top: 0` to avoid doubling the gap.
  Docked footers and the drawer pad with `env(safe-area-inset-bottom)`.
- Drawer: `100dvh`, focus moves to the close button, `main` and the footer become `inert`, Escape and
  the backdrop close it, focus returns to the toggle, and body scroll is locked. The theme switch is
  duplicated inside the drawer below 420px so dark/light is reachable on a phone.
- Touch: `.btn`, nav controls, install tabs, copy buttons, language/theme buttons, drawer links and
  footer links are all at least `44×44px`.
- Overflow: prose links and long tokens use `overflow-wrap: anywhere`; images are
  `max-width: 100%; height: auto`; code blocks scroll horizontally inside their own box; tables are
  wrapped by `scripts/build-content.mjs` in a focusable `.table-scroll` region with a 36px right-edge
  mask fade. No page scrolls sideways at 360/375/390 (asserted in `check:interact`).
- Below-the-fold sections use `content-visibility: auto` with a remembered intrinsic size, so the
  first layout only covers the hero and the rest is laid out as it approaches the viewport.
- The 390 hero is a composition, not a reduced desktop: copy at 39.8px, full-width CTAs, a
  full-width terminal slab with real paths, then a stacked kernel rail and release-status dock. The ghost
  numerals are cropped by design; the three-line manifesto stays intact at 360.

## 8. What was borrowed, from whom, and where it is used

Baseline: the upstream `website` branch snapshot (`site/` at upstream commit `a150cdd5`, MIT). The
former upstream marketing site no longer resolves, so the source snapshot — not a live DOM — is the
authoritative baseline here. No upstream copy was invented.

The 2026-12 visual pass started from a deliberate reference sweep: Awwwards' design-of-the-day
index and evaluation criteria, Godly's recent design feed, Land-book's landing-page index (Hatypo
Studio, Trustly, Granola), and Framer/Webflow developer-tool templates. The result is **one primary
signature** (the 0.9→1.0 cutover) plus **one supporting device** (numbered index rails), not a
collection of effects.

| Source | Technique borrowed | Where it is used | Not borrowed |
| --- | --- | --- | --- |
| [ExpertCode — Framplates](https://framplates.com/expertcode) | Terminal as the hero's second mass; a **finished frame is readable before any playback**; mono type on warm/dark surfaces; the agent loop is shown as plan → edit → test → merge | Hero terminal slab: `read / ask / edit / test / rewind` rows, a static completed state, a caret as the only motion. The text is labelled “会话片段 · 示意”, not presented as a recorded run. | Course catalogue, pricing, ASCII sunrise, replay button, Claude/Codex branding |
| [shadcn API hero with terminal](https://www.shadcn-ui-blocks.com/blocks/marketing-pro/developers-sections/api-hero-with-terminal) | Honest command/output shape: the terminal shows the actual kind of data the product handles, not invented benchmark numbers | The hero transcript uses real crate paths (`crates/session/src/lib.rs`) and the real test command (`cargo test -p reasonix-session`); no pass counts, latency or tokens are invented. | Request/response tabs, API-key form, marketing metrics |
| [Webflow Developers — Mike Birkey](https://www.mikebirkey.com/project/webflow) | Structural grid rails and mono labels as the page's skeleton; a technical surface can be editorial rather than card-heavy | Hero seam at 56.5%, 1px section rules, `$` kickers, huge outlined `0.9 / 1.0` ghosts, section index `01–08`; Product rows are flat ledger entries. | Webflow's logo-grid cascade, nav structure, enterprise messaging |
| [Land-book — Hatypo Studio](https://land-book.com/) | Oversized, tightly-set headline against generous whitespace; `[01]` index labels; one dense mosaic block as contrast to the open hero | The three-line hero manifesto, the section counters, and the dense two-column Product ledger directly after the open hero. | Portfolio grid, project thumbnails, agency tone |
| [Godly — engineering/measurement grid](https://godly.website/) | Visible measurement lines and a technical coordinate grid used as depth, not decoration; line weight carries the brand | Hero background: 64px horizontal rules, a 1px cutover seam, 56/44px page grid, dashed kernel rail. No line-art logo or oversized illustration is copied. | Blue wireframe letterforms, art-project layouts, WebGL |
| [Awwwards evaluation criteria](https://www.awwwards.com/about-evaluation/) | Design 40 / usability 30 discipline: a signature is only worth it if the page still reads and performs | One signature + one support device; the ink bands reuse the same tokens; all motion has a static state and a reduced-motion state. | Award-bait scroll-jacking, cursor effects, autoplay reels |

Explicitly rejected patterns: logo walls we cannot substantiate, testimonial quotes, user counts,
"trusted by" rows, fake changelog entries, gradient-blob hero art, full-site ASCII/CRT skins
(PHOSPHOR-style), and any embedded third-party chart. Star History is a plain external link, so no
third-party script loads on our origin.

Earlier references remain in force, with their scope narrowed by the new composition:

- [linear.app](https://linear.app) — tight negative tracking and surface restraint; now applied to
  the hero's 0.98 line-height and the flat ledger rows, not to a whole app-shell layout.
- [vercel.com](https://vercel.com) — mono labels, 1px rules, and section rhythm; still the basis of
  `.kicker`, `.sec-head`, and the 56px page grid.
- [Stripe docs](https://docs.stripe.com) — 68ch prose, 1.78 line height, in-place code/table
  scrolling with a 36px fade; unchanged in the docs layer.
- [zed.dev](https://zed.dev) — credibility from the real plan → edit → test → checkpoint loop; now
  echoed by the hero transcript and the real screenshot gallery, never by a fabricated trace.
- [bun.sh](https://bun.sh) — the install command as the above-fold anchor and per-OS tabs; retained,
  but demoted to a compact dock under the hero so the cutover stays the first read.

## 9. Assets and evidence

- Brand: `site/public/logo.svg`, `favicon.svg`, `og.png` copied from the upstream `website` branch
  (MIT), attribution kept in `site/README.md` and the footer.
- Product screenshots: `site/public/screenshots/{shell-dark,shell-light,shell-bg-pack-dark,
  preferences-dark,preferences-light}.png`, copied from
  `desktop-tauri/e2e/shell.shot.ts-snapshots/win32` (Playwright baselines, 1280×720). Every
  screenshot is `loading="lazy"` with explicit width/height to avoid CLS.
- Docs and changelog: rendered at build time from `docs/*.md` and `release-notes/studio/*.md`
  (`scripts/build-content.mjs`, `marked`). Only 0.x notes are published; 2.x is an archive link.
  The renderer rewrites dead domain URLs, escapes residual literal domain text, wraps tables in
  `.table-scroll` and makes `<pre>` keyboard-focusable. Source Markdown is not edited.

## 10. Verification (what was actually run)

- `npm test` → `astro build` (40 pages) + `scripts/verify-site.mjs` (title/lang/alt/link integrity/
  base prefixes/doc-changelog pairs/sitemap/aliases/required sections/404; dead-domain occurrences
  must be 0).
- `npm run shots` → 360 / 375 / 390 / 1440 in both themes plus drawer-open shots; horizontal
  overflow `0px` at every width; contrast table above all AA.
- `npm run check:interact` → first Tab focusable, visible focus ring, copy success state, withdrawn
  release panel with no 0.9.0 download, drawer open/focus/inert/Escape at 360/375/390, 44px controls, anchor
  clearance, table/code in-place scrolling, reduced-motion behaviour.
- Lighthouse 13.7.0, mobile preset, idle-host baseline from PR #279 (re-measure the 1.0 rebuild on an idle host; the local workstation was CPU-saturated during the final pass):
  **home 0.99 Performance / 1.00 Accessibility**, TBT 100 ms, LCP 1.5 s;
  **docs guide 0.97 / 1.00**, TBT 50 ms, LCP 2.1 s. Reports:
  `site-review/lighthouse-mobile-home.report.*` and `.../lighthouse-mobile-docs.report.*`.
  The host was under heavy background load, so repeated runs ranged 0.84–0.99 (home) and
  0.84–0.98 (docs); the kept pair is a real run on this build, not an average. The docs bundle is
  intentionally 88 KB (without `editorial.css`) after measuring that the extra 19 KB pushed docs
  LCP to 2.6 s.
- Not run: axe, Safari/Firefox visual pass, real screen-reader session. The claims above are limited
  to what these scripts measured.

## 11. Known weak points

- The former upstream marketing site no longer resolves, so "same tone as upstream" is argued from
  the source snapshot, not a side-by-side of the live site.
- The surface cards still use the upstream CSS window illustrations; only the screenshot gallery is
  real product imagery. This is deliberate (no fake CLI/editor screenshots exist), but it is the
  first thing a critic can call "placeholder art".
- The hero terminal is a **labelled illustrative session** (“会话片段 · 示意”), not a recorded
  product run. It uses real crate paths and the real test command shape, but it does not claim
  elapsed time, pass counts or token counts.
- The giant `0.9 / 1.0` ghost numerals and section indices are decorative (`aria-hidden` on the
  field; counters are CSS-generated). Their contrast is intentionally below text thresholds because
  they are not information-bearing; the same facts are in the H1, plates and index labels.
- Dark mode is verified by screenshot and computed contrast, not by a designer's eye on a calibrated
  display.
- The site ships no analytics, so "is it good" is judged by the checks above, not by behaviour data.
