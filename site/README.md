# Reasonix website (this fork)

The public site for **1012905/DeepSeek-Reasonix-rs**, published by GitHub Pages at
<https://1012905.github.io/DeepSeek-Reasonix-rs/>.

It is a continuation of the upstream Reasonix website (Astro 7 project from the upstream `website`
branch), re-pointed at this repository. Product clients are not here; this branch only carries the
site and its docs/changelog rendering.

## Licence boundary

- The **product** in this repository (`crates/`, `desktop-tauri/`, CLI, etc.) is **GPL-3.0-only**, see
  the repository root `LICENSE`.
- The **site** in `site/` is a modified copy of the upstream website and remains **MIT**, see
  `site/LICENSE` (Copyright (c) 2026 Reasonix Contributors). Brand assets (`logo.svg`,
  `favicon.svg`, `og.png`) and the product screenshots come from the upstream/this repository and are
  used with attribution; the footer links both licences.
- Nothing on the site is an official upstream release page. 0.9.0 is described as the last release
  that still contains the Go kernel; 0.10.0 is the pure-Rust line and is not released.

## What is generated

| Input | Output | Script |
| --- | --- | --- |
| `../docs/*.md` (seven guides) | `.generated/docs.json`, rendered at `/docs/…` and `/zh/docs/…` | `scripts/build-content.mjs` |
| `../release-notes/studio/*.md` (0.x only) | `.generated/releases.json`, rendered at `/changelog/…` and `/zh/changelog/…` | `scripts/build-content.mjs` |
| `src/pages/**` | `dist/` (43 pages, sitemap, robots, 404) | `astro build` |

No upstream worker, account service or release API is called at build time. The build is
self-contained: `npm ci` plus the repository checkout.

## Local commands

```sh
cd site
npm ci
npm test              # unit tests + content build + astro build + verify-site
npm run dev           # http://localhost:4321/DeepSeek-Reasonix-rs/
npm run verify        # dist quality gate only (needs a prior build)
npm run shots         # 390/768/1440 × dark/light screenshots into site/.shots
npm run check:interact  # keyboard, focus, copy, tabs, mobile nav, reduced motion (needs Playwright)
```

`npm run shots` and `npm run check:interact` reuse the Playwright installation from
`desktop-tauri/node_modules`; set `PLAYWRIGHT_ROOT` if that checkout lives elsewhere. They are local QA
tools and are not part of CI.

## Deployment

- `.github/workflows/site-ci.yml` — builds and runs the same gate on pushes and PRs to `website`.
- `.github/workflows/pages.yml` — on pushes to `website` (or manual dispatch), builds `site/dist`,
  uploads it as a Pages artifact and deploys through the `github-pages` environment.
- Pages must be enabled once for the repository with **Source: GitHub Actions**. The workflow needs
  `pages: write` and `id-token: write`, which are declared in the file.

`site` and `base` in `astro.config.mjs` are set to `https://1012905.github.io` and
`/DeepSeek-Reasonix-rs`; every internal link goes through `src/lib/site.ts` so the base prefix is never
hand-written.

## Design notes

`DESIGN.md` records the goals, type/space/colour tokens with measured contrast, motion rules, and the
reference study behind the layout (Zed, Bun, Tauri, Astro, plus the upstream snapshot). Read it before
changing the landing page.
