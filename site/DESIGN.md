# Reasonix site — design decisions

Status: applies to the `website` branch of `1012905/DeepSeek-Reasonix-rs`, published at
<https://1012905.github.io/DeepSeek-Reasonix-rs/>. This note records what the site is trying to do,
how it is built, what was borrowed from which real site, and what is still weak.

This is a **continuation** of the upstream Reasonix site (Astro project from the upstream `website`
branch, MIT), not a new brand. The product source in this repository is GPL-3.0-only; the site's own
code keeps the upstream MIT terms. The site never claims to be an official upstream release or an
upstream endorsement.

## 1. Design goals

1. **Answer "what is this" above the fold** — one Chinese sentence, then a real install command for
   the visitor's OS. No carousel, no signup.
2. **Prove it is a product, not a landing page for a product** — real screenshots from the
   repository's Playwright baselines, real release assets, real version numbers.
3. **Be honest about the fork** — 0.9.0 is the last release containing the Go kernel, 0.10.0 is the
   pure-Rust line and is not released. The upstream repository is linked, not hidden.
4. **Stay in the Reasonix lineage** — same wordmark, Inter + JetBrains Mono, blue→violet accent,
   light/dark via `data-theme`, terminal-flavoured microcopy (`$` kickers). A visitor arriving from
   the former upstream site should recognise the family immediately.
5. **Chinese is the default reading language** — `/` is zh-CN, `/en/` is the English mirror, and the
   old `/zh/…` paths stay as 200 canonical aliases rather than 404s.
6. **Work without JavaScript for reading** — every page is statically rendered; JS only adds copy
   feedback, tab switching, theme persistence, mobile navigation and reveal motion.

Non-goals: accounts, pricing, community forum, telemetry, any call to an upstream service. Those
routes existed upstream and were removed rather than restyled.

## 2. Information architecture

| Path | Purpose | Language pair |
| --- | --- | --- |
| `/` | Landing page: value prop, install, four surfaces, capability grid, screenshots, versions, lineage, Registry, Star History | `/en/` |
| `/docs/` | Doc index generated from `docs/*.md` | `/en/docs/` |
| `/docs/guide/` … `/docs/migrating/` | Rendered guides (GUIDE, CLI, ACP, EXTENSIONS, CONFIG_PATHS, MIGRATING) | `/en/docs/…` |
| `/changelog/` | Index of the 0.x line only; 2.x is an archive link to the upstream repository | `/en/changelog/` |
| `/changelog/v0.9.0/` … | One page per release note in `release-notes/studio/` (0.x only) | `/en/changelog/…` |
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
3. install panel — macOS / Linux / Windows tabs, copy button, per-OS caveats
4. four surfaces — Desktop (Studio) / Terminal (`reasonix`) / Browser (`reasonix web`) /
   DeepSeek Harness (`dsh` plugin); VS Code is a separate ACP-client line, not a shipped surface
5. capability differences — cache-aware context, permission levels, checkpoints, MCP, extension
   protocol, bring-your-own model key
6. real screenshots — five win32 baselines with captions
7. versions — 0.9.0 today, 0.10.0 pure Rust, 1.x upstream maintenance
8. lineage — where this site sits, licence boundary
9. Registry — signed community content repository, reviewed by PR
10. Star History — external link, no embedded chart script
11. footer — GPL product / MIT site attribution, upstream repo, star history

## 3. Grid, spacing and tokens

All design tokens now live in **`src/styles/tokens.css`**; `global.css` and `site.css` consume them
and `refine.css` is the responsive/micro-interaction layer loaded last. No component should
introduce a one-off colour, radius or shadow.

- Content width `1180px`; page gutter `clamp(20px, 5vw, 40px)` — 20px at 360/375/390, 40px on wide
  screens. Reading measure `68ch`; hero subcopy and section heads are narrower.
- Spacing scale (`--s-1` … `--s-10`): `4, 8, 12, 16, 24, 32, 48, 64, 96, 120`. Section top padding
  is `120px` desktop, `96px` under 760px; `.divider + section` uses `32px` on phones. Section head
  to content is `48px` desktop, `32px` mobile.
- Radii: `6 / 9 / 13 / 20px`, pill for chips. One hairline border (`--line`, plus
  `--line-alpha` for translucent rules); shadows are layered (`--shadow-1/2/3`) and always paired
  with an inset top highlight (`--highlight`) so cards keep an edge in dark mode.
- Column model: CSS grid with `repeat(2, minmax(0, 1fr))` for feature cards and four equal tracks
  for surfaces, collapsing to one column at 860px and 640px.
- Card interior: `24–28px` padding desktop, `18–24px` on phones.

## 4. Type scale

Fonts: **Inter Variable** (sans), **JetBrains Mono Variable** (mono), both self-hosted through
`@fontsource-variable` — no Google Fonts, no external CDN. The Latin Inter file is preloaded;
Chinese falls back to PingFang SC / Microsoft YaHei.

| Role | Token / value | Line height | Tracking |
| --- | --- | --- | --- |
| Hero H1 (en) | `clamp(32px, 7vw + 0.4rem, 68px)` | 1.08 | −0.035em |
| Hero H1 (zh) | `clamp(34px, 5.2vw + 0.9rem, 62px)` | 1.18 | 0 |
| Section H2 | `clamp(26px, 4.2vw + 0.5rem, 48px)` | 1.24 | −0.02em |
| Doc / changelog H1 | `clamp(28px, 5.6vw + 0.5rem, 54px)` | 1.12 | −0.025em |
| Prose H2 / H3 / H4 | `20.8–26px` / `16.8–19.2px` / `16px` | 1.32 / 1.4 / 1.45 | 0 |
| Body | `16px` | 1.65 | 0 |
| Docs prose | `16px` | 1.78 | 0 |
| Kicker / eyebrow | `13.5px` mono | 1.4 | 0.02em |
| Meta, captions | `12–12.5px` mono | 1.4 | 0.01em |

At 360, 375 and 390 the ladder bottoms out at 34 / 26 / 20.8 / 16.8 / 16px, so the hierarchy
survives without a 40px H1 crowding a 320px content column. Only two weights in practice: 600 for
headings and emphasis, 400/500 for body. Numbers in the version table use tabular figures.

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

**Texture.** The page canvas is one background stack, not an image request: a top accent bloom
(`--accent-glow`), a 56px (44px on phones) engineering grid at 2.4–2.6% ink alpha, and a masked dot
grid behind the hero. The Star History card repeats a 32px grid. This adds depth without shipping a
texture file or a blend-mode layer that would cost paint time on mobile.

Measured with the real computed colours in `scripts/screenshots.mjs` (WCAG 2.x relative
luminance, foreground against the body background):

| Sample | Dark | Light |
| --- | --- | --- |
| body text (`--ink`) | 15.02:1 | 17.75:1 |
| subcopy (`--ink-2`) | 9.18:1 | 7.46:1 |
| feature body | 9.18:1 | 7.46:1 |
| muted (`--ink-3`) | 5.26:1 | 5.27:1 |
| nav links | 9.18:1 | 7.46:1 |

All sampled pairs clear WCAG AA for normal text (4.5:1). Non-text UI (borders, chips) is decorative
and never the only signal. Focus rings use a 2px accent outline with a 3px offset, applied through
`:focus-visible` to links, buttons, inputs, tabindex targets and scroll regions.

## 6. Motion and micro-interactions

- Principles: motion explains state change, never decorates an idle page. One axis per element
  (opacity + ≤10px vertical), no parallax, no autoplay video, no looping marquee.
- Entrance: `.reveal` fades from `opacity: 0` and `translateY(10px)` over `0.45s` with
  `cubic-bezier(0.22, 1, 0.36, 1)`. An `IntersectionObserver` watches **section containers**, not
  every card, so observing a section never forces a skipped `content-visibility` section to render.
- Hover: feature/doc cards lift `3px` with `--shadow-2` and an accent border; buttons lift `1px`.
  These run only under `@media (hover: hover)` so touch devices do not get sticky hover states.
- Links in prose grow a 1px underline from left to right over `0.25s` on hover/focus instead of a
  hard `text-decoration` switch.
- Copy buttons swap to “Copied” for 1.6s and announce the result through a visually hidden
  `role="status"` live region (`#rx-status`).
- `prefers-reduced-motion: reduce`: `html { scroll-behavior: auto }`, all animation/transition
  durations collapse to `0.001ms`, `.reveal` is only animated under
  `prefers-reduced-motion: no-preference`, and hover lifts are removed. Verified by
  `npm run check:interact`.
- Performance note: the mobile header intentionally uses a 96% opaque background rather than
  `backdrop-filter`. A blurred fixed header forced a full-document layout task on load and cost
  roughly 0.2 of the Lighthouse performance score; the solid tint is visually equivalent at this
  opacity and keeps TBT near zero.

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

## 8. What was borrowed, from whom, and why it fits

Baseline: the upstream `website` branch snapshot (`site/` at upstream commit `a150cdd5`, MIT). The
former upstream marketing site no longer resolves, so the source snapshot — not a live DOM — is the
authoritative baseline here. No upstream copy was invented.

| Source | Borrowed | Not borrowed | Why it fits Reasonix |
| --- | --- | --- | --- |
| Upstream `website` snapshot | Wordmark and SVG assets, H1 sentence, Inter + JetBrains Mono, blue→violet accent, `data-theme`, `$` kickers, honesty about versions | Account, login, community, skills, remote routes and their components/data | Continuation, not a rebrand: a visitor from the former upstream site must land in the same visual family. The removed routes all depended on upstream workers/identity. |
| [linear.app](https://linear.app) | **Type + surface restraint**: near-neutral canvas, one accent, tight negative tracking on large headings, hairline borders instead of heavy cards, sparse shadow use | Its app-shell layout, product mockups, gradient hero art | The site sells a local coding agent, not a SaaS workspace; borrowing the restraint keeps the product screenshots as the only loud element. |
| [vercel.com](https://vercel.com) | **Section rhythm + mono labels**: small uppercase mono kickers, generous section padding, 1px dividers, a faint grid/technical texture, dark-first contrast | Its triangle brand system, deployment dashboard metaphors, black/white inversion gimmicks | Gives a developer-tool reading rhythm without copying a recognizable brand layout. The grid is set at 2.4% ink so it reads as paper texture, not decoration. |
| [Stripe docs](https://docs.stripe.com) | **Prose craft**: ~68ch measure, 1.78 line height on mobile, clear H2/H3 hierarchy, code blocks and tables that scroll in place, caption-sized metadata | Its three-column docs shell, search UI, interactive API explorer | The docs here are generated from Markdown; the reading experience is the product. The table wrapper with a fade edge is the one structural idea taken directly. |
| [zed.dev](https://zed.dev) | Credibility from a real plan → edit → test → checkpoint trace, framed as product UI | The dense multi-panel hero mockup (Rust file + git + agent thread + comments) | Reasonix's differentiator is the same loop. We cannot ship a fabricated trace, so the loop is shown with real screenshots instead of an invented animation. |
| [bun.sh](https://bun.sh) | Install command as the above-fold visual anchor, OS tabs, visible copy button; claims carry caveats instead of decorative benchmarks | Four benchmark blocks and speed charts | The product has no benchmark suite to cite, so the page states what is verifiable (asset list, signing status, kernel line) and omits performance numbers entirely. |
| [tauri.app](https://tauri.app) | Tabs inside one command block (shell/PM there, OS here); command text as the artefact | Thin four-card feature row that delegates substance to docs | Reasonix ships per-OS binaries with different caveats (no Intel mac, no arm64 Linux, unsigned Windows installer); tabs are the honest way to show that. |
| [astro.build](https://astro.build) | Category tabs over a gallery of real screenshots in app/browser chrome; attributed numbers | Merch tile, theme marketplace, ecosystem breadth | Five win32 screenshots exist in-repo; a captioned gallery with truthful labels maps directly onto them without inventing UI states. |

Explicitly rejected patterns: logo walls we cannot substantiate, testimonial quotes, user counts,
"trusted by" rows, fake changelog entries, gradient-blob hero art, and any embedded third-party
chart. Star History is a plain external link, so no third-party script loads on our origin.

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
- `npm run check:interact` → first Tab focusable, visible focus ring, copy success state, install tab
  switching + arrow-key wrap, drawer open/focus/inert/Escape at 360/375/390, 44px controls, anchor
  clearance, table/code in-place scrolling, reduced-motion behaviour.
- Lighthouse 13, mobile preset, home: **Performance 0.99 / Accessibility 1.00** (repeated runs
  0.97–0.99); docs guide: **0.91 / 1.00**. Reports in `site-review/lighthouse-mobile-home.report.*`
  and `site-review/lighthouse-mobile-docs.report.*`.
- Not run: axe, Safari/Firefox visual pass, real screen-reader session. The claims above are limited
  to what these scripts measured.

## 11. Known weak points

- The former upstream marketing site no longer resolves, so "same tone as upstream" is argued from
  the source snapshot, not a side-by-side of the live site.
- The surface cards still use the upstream CSS window illustrations; only the screenshot gallery is
  real product imagery. This is deliberate (no fake CLI/editor screenshots exist), but it is the
  first thing a critic can call "placeholder art".
- Dark mode is verified by screenshot and computed contrast, not by a designer's eye on a calibrated
  display.
- The site ships no analytics, so "is it good" is judged by the checks above, not by behaviour data.
