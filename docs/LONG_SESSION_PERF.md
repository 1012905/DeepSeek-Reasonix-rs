---
owner: @1012905
backup: @esengine
status: active
reviewed: 2026-12-06
---

# Long-session performance

Numbers below come from `desktop-tauri/src/ui/Transcript.perf.test.ts`, which
renders a synthetic transcript in jsdom and reports what the render window and
the stream append path actually cost. Run it directly:

```sh
cd desktop-tauri && pnpm vitest run src/ui/Transcript.perf.test.ts --reporter=verbose
```

## What it measures

- **Mount cost and footprint** at 5,000 and 20,000 messages: median of five
  renders after one warm-up render, plus the number of mounted `.chunk` groups
  and the total DOM node count in the transcript.
- **Streamed-append cost** over a 5,000-message history: 1,000 deltas through
  the production `appendText` path, against a reference path that copies the
  whole array and clones the open card per token — the pre-`#290` behaviour.

The assertions only guard what the numbers depend on: the mounted group count
stays inside `maxMountedGroups`, a 4x deeper history does not cost 4x the mount,
and the incremental path beats the full-copy baseline. Absolute milliseconds are
not asserted; they differ per machine and per jsdom version.

## Recorded run

Windows 11, Node 22, vitest 5.1.2, jsdom, 2026-12-06:

| history | mount median | mounted groups | DOM nodes |
| --- | --- | --- | --- |
| 5,000 messages | 74.5 ms | 6 | 114 |
| 20,000 messages | 77.1 ms | 6 | 114 |

| stream | deltas | production | full-copy baseline | ratio |
| --- | --- | --- | --- | --- |
| 5,000-message history | 1,000 | 0.59 ms | 42.9 ms | 73x faster |

## What this does not cover

- Real webview frame timing, GPU compositing and process RSS in the packaged
  Tauri app. jsdom measures JavaScript work, not paint.
- The window size is a fixed 120 px row estimate; a transcript of very tall
  cards (long tool output, images) mounts fewer groups per screen than the
  estimate assumes, which is safe for footprint but not measured here.
- Scroll-anchoring behaviour when a page is prepended above the viewport is
  covered by `docs/TRANSCRIPT_PAGING_UI.md` and its tests, not by this file.
