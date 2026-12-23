# Reasonix website (this fork)

The public site for **1012905/DeepSeek-Reasonix-rs**, published by GitHub Pages at
<https://reasonix.qd.je/>.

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
  that still contains the Go kernel; the current pure-Rust line publishes `1.0.0-alpha.N` and has no
  stable `1.0.0` release yet. `src/data/release-line.json` is the single source for every version
  number, date and download entry the pages render.

## What is generated

| Input | Output | Script |
| --- | --- | --- |
| `../docs/*.md` (the seven documents `scripts/content-manifest.mjs` declares) | `.generated/docs.json`, rendered at `/docs/…` and `/zh/docs/…` | `scripts/build-content.mjs` |
| `../release-notes/studio/*.md` (the versions `release-line.json` lists) | `.generated/releases.json`, rendered at `/changelog/…` and `/zh/changelog/…` | `scripts/build-content.mjs` |
| `src/pages/**` | `dist/` (58 pages, sitemap, robots, 404) | `astro build` |

`docs/` and `release-notes/` are not on this branch: they belong to `main`, except the migration
pair, which only the seed commit carries. `scripts/stage-content.mjs` writes exactly those inputs
from the refs, so `prebuild`, `test`, `dev` and CI read the same bytes.

No upstream worker, account service or release API is called at build time. The build needs `npm ci`,
a checkout whose object store holds `origin/main` and the seed commit, and nothing else. A fresh
clone reaches the seed commit by SHA only:

```sh
git fetch --depth=1 origin 64ac95efed9922d30342d47e9502e2e7f131fe46
```

## Local commands

```sh
cd site
npm ci
npm run stage         # write the Markdown inputs from their refs
npm run stage:check   # report drift against the refs, write nothing
npm test              # unit tests + stage + content build + astro build + verify-site
npm run dev           # http://localhost:4321/
npm run verify        # dist quality gate only (needs a prior build)
npm run shots         # 390/768/1440 × dark/light screenshots into site/.shots
npm run check:interact  # keyboard, focus, copy, tabs, mobile nav, reduced motion (needs Playwright)
```

`npm run shots` and `npm run check:interact` reuse the Playwright installation from
`GUI/desktop-tauri/node_modules`; set `PLAYWRIGHT_ROOT` if that checkout lives elsewhere. They are
local QA tools and are not part of CI.

## Deployment

- `.github/workflows/pages.yml` — on pushes to `website` (or manual dispatch), checks out `main` and
  the seed commit as object stores, then runs `npm test`, whose `stage` step writes the declared
  Markdown inputs through `scripts/stage-content.mjs`; `SITE_CONTENT_LIVE` and `SITE_CONTENT_SEED`
  name the stores. The build output `site/dist` is uploaded as a Pages artifact and deployed through
  the `github-pages` environment.
- Pages must be enabled once for the repository with **Source: GitHub Actions**. The workflow needs
  `pages: write` and `id-token: write`, which are declared in the file.

`site` in `astro.config.mjs` is `https://reasonix.qd.je` and `base` is `/`; every internal link goes
through `src/lib/site.ts` so the origin is never hand-written.

## Design notes

`DESIGN.md` records the goals, type/space/colour tokens with measured contrast, motion rules, and the
reference study behind the layout (Zed, Bun, Tauri, Astro, plus the upstream snapshot). Read it before
changing the landing page.
