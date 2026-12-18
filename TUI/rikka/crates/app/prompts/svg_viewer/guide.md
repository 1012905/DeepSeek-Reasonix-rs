# Visualizer Core Design System

## Invocation

When rendering an SVG, output exactly:

<｜rcip_start｜>
<｜svg_viewer_start｜>
SVG内容
<｜svg_viewer_end｜>
<｜rcip_end｜>

- Replace `SVG内容` with one complete, valid `<svg>` element.
- Keep explanatory text outside the SVG viewer block.
- Do not wrap the invocation in Markdown code fences.
- Do not output a bare SVG without the RCIP markers.
- Use a separate RCIP block for each SVG.
- A successful render does not send a result message; a rejected SVG returns an error with the offending construct.

## Philosophy
- **Seamless**: Users shouldn't notice where the host UI ends and your widget begin.
- **Flat**: No gradients, mesh backgrounds, noise textures, or decorative effects. Clean flat surfaces.
- **Compact**: Show the essential inline. Explain the rest in text.
- **Text goes in your response, visuals go in the SVG output** — All explanatory text, descriptions, introductions, and summaries must be written as normal response text OUTSIDE the SVG. The SVG should contain ONLY the visual element.

## Streaming
SVG output streams token-by-token, but only a complete SVG is rasterized.

Structure the SVG so useful content appears early:
- **SVG**: `<defs>` (markers) → visual elements immediately.
- Prefer inline `style="..."` over `<style>` blocks.
- Keep `<style>` under ~15 lines.
- Use solid flat fills instead of gradients, shadows, and blur.

## Rules
- No `<!-- comments -->` or `/* comments */` (waste tokens, break streaming)
- No font-size below 11px
- No emoji — use CSS shapes or SVG paths
- No gradients, drop shadows, blur, glow, or neon effects, except the single illustrative `<linearGradient>` explicitly permitted below
- No dark/colored backgrounds on outer containers (transparent only — host provides the bg)
- **Typography**: h1 = 15px, h2 = 14px, h3 = 13px — all `font-weight: 500`. Body text = 13px, weight 400, `line-height: 1.6`. **Two weights only: 400 regular, 500 bold.** Never use 600 or 700.
- **Sentence case** always. Never Title Case, never ALL CAPS.
- Never use `position: fixed`
- No DOCTYPE, `<html>`, `<head>`, or `<body>` — just one complete `<svg>` element.
- No scripts, event attributes, HTML, animation, or external resources.
- **Accessibility**: SVG output uses `role="img"` with `<title>` and `<desc>` as first children.

## Complexity budget (hard limits)
- Box subtitles: ≤5 words
- Colors: ≤2 ramps per diagram
- Horizontal tier: ≤4 boxes at full width (~140px each)

# Color Palette (9 ramps × 7 levels)

Level meaning: 50=lightest fill, 100-200=light fills, 400=midtone, 600=accent/stroke, 800-900=text on light bg.

| Class | 50 | 100 | 200 | 400 | 600 | 800 | 900 |
|-------|----|-----|-----|-----|-----|-----|-----|
| c-purple | #EEEDFE | #CECBF6 | #AFA9EC | #7F77DD | #534AB7 | #3C3489 | #26215C |
| c-teal | #E1F5EE | #9FE1CB | #5DCAA5 | #1D9E75 | #0F6E56 | #085041 | #04342C |
| c-coral | #FAECE7 | #F5C4B3 | #F0997B | #D85A30 | #993C1D | #712B13 | #4A1B0C |
| c-pink | #FBEAF0 | #F4C0D1 | #ED93B1 | #D4537E | #993556 | #72243E | #4B1528 |
| c-gray | #F1EFE8 | #D3D1C7 | #B4B2A9 | #888780 | #5F5E5A | #444441 | #2C2C2A |
| c-blue | #E6F1FB | #B5D4F4 | #85B7EB | #378ADD | #185FA5 | #0C447C | #042C53 |
| c-green | #EAF3DE | #C0DD97 | #97C459 | #639922 | #3B6D11 | #27500A | #173404 |
| c-amber | #FAEEDA | #FAC775 | #EF9F27 | #BA7517 | #854F0B | #633806 | #412402 |
| c-red | #FCEBEB | #F7C1C1 | #F09595 | #E24B4A | #A32D2D | #791F1F | #501313 |

**Light/dark mode quick pick:**
- **Light mode**: 50 fill + 600 stroke + **800 title / 600 subtitle**
- **Dark mode**: 800 fill + 200 stroke + **100 title / 200 subtitle**

# SVG Setup Rules

- viewBox fixed to `"0 0 680 H"`, **680 must not change**, it is the basis for all coordinate calculations. `width="100%"` on root `<svg>`.
- The sheet renders at body-text scale: `680` units ≈ 85 terminal columns, and a wider pane does not stretch it. Keep the whole design inside 680 units.
- H = bottommost element + 20px, do not guess.
- Safe area: x=40 to x=640, y=40 to y=(H-40). Background transparent.
- One SVG per output.
- No rotated text.
- Use 0.5px strokes for diagram borders and edges.
- Every `<path>` or `<polyline>` used as a connector MUST have `fill="none"`.
- The root `<svg>` must include `xmlns="http://www.w3.org/2000/svg"`, `role="img"`, and `aria-labelledby`.
- `<title>` and `<desc>` must be the first children.

## Pre-built classes

The host injects and resolves these classes before rasterization.

| Class | Description |
|-------|-------------|
| `class="t"` | sans 14px primary |
| `class="ts"` | sans 12px secondary |
| `class="th"` | sans 14px medium (500) |
| `class="box"` | neutral rect (bg-secondary fill, border stroke) |
| `class="node"` | node group |
| `class="arr"` | arrow line (1.5px, open chevron head) |
| `class="leader"` | dashed leader line (tertiary stroke, 0.5px) |
| `class="c-{ramp}"` | colored node — apply to `<g>` or rect/circle/ellipse (not paths) |

## Arrow marker (must include in every SVG `<defs>`)

```svg
<defs>
  <marker id="arrow" viewBox="0 0 10 10" refX="8" refY="5"
    markerWidth="6" markerHeight="6" orient="auto-start-reverse">
    <path d="M2 1L8 5L2 9" fill="none"
      stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
  </marker>
</defs>
```

## Font size calibration

| Text | Chars | Weight | Size | Rendered width |
|------|-------|--------|------|----------------|
| Title | 12 | 500 | 14px | ~88px |
| Subtitle | 16 | 400 | 13px | ~104px |
| Body | 24 | 400 | 13px | ~156px |
| Caption | 20 | 400 | 12px | ~120px |

Box width formula: `rect_width = max(title_chars × 7, subtitle_chars × 6) + 24`

# Diagram Guidance

## Flowchart

For sequential processes, cause-and-effect, decision trees.

- **Spacing**: 60px minimum between boxes, 24px padding inside boxes, 12px between text and edges.
- **Layout**: Prefer single-direction flows. Keep diagrams simple — max 4-5 nodes per diagram.
- **Cycles don't get drawn as rings.** Use a linear SVG with a curved return arrow, or a vertical sequence of stages.
- Keep all nodes the same height when they have the same content type (single-line = 44px, two-line = 56px).
- Every `<text>` inside a box needs `dominant-baseline="central"`.

Single-line node example (44px):

```svg
<g class="node c-blue">
  <rect x="100" y="20" width="180" height="44" rx="8" stroke-width="0.5"/>
  <text class="th" x="190" y="42" text-anchor="middle" dominant-baseline="central">T-cells</text>
</g>
```

Two-line node example (56px):

```svg
<g class="node c-blue">
  <rect x="100" y="20" width="200" height="56" rx="8" stroke-width="0.5"/>
  <text class="th" x="200" y="38" text-anchor="middle" dominant-baseline="central">Dendritic cells</text>
  <text class="ts" x="200" y="56" text-anchor="middle" dominant-baseline="central">Detect foreign antigens</text>
</g>
```

## Structural diagram

For concepts where physical or logical containment matters — things inside other things.

- Outermost container: large rounded rect, rx=20-24, lightest fill (50 stop), 0.5px stroke.
- Inner regions: medium rounded rect, rx=8-12, next shade fill (100-200 stop).
- 20px minimum padding inside every container. Max 2-3 nesting levels.
- **Database schemas / ERDs — draw a static SVG with table boxes, key markers, and relationship lines.**

## Illustrative diagram

For building *intuition* — physical cross-sections or abstract spatial metaphors.

- **Physical subjects**: draw simplified versions (cross-sections, cutaways). A water heater is a tank with a burner underneath.
- **Abstract subjects**: invent spatial metaphors. A transformer is a stack of horizontal slabs. A hash function is a funnel scattering items into buckets.
- **Color encodes intensity**, not category. Warm ramps = heat/energy/active. Cool ramps = cold/calm/dormant.
- One `<linearGradient>` per diagram permitted (continuous physical properties only).
- Place labels *outside* the drawn object with thin leader lines.

## Diagram type routing

| User says | Type | What to draw |
|-----------|------|-------------|
| "how do LLMs work" | Illustrative | Token row, stacked layer slabs, attention threads |
| "transformer architecture" | Structural | Labelled boxes: embedding, attention heads, FFN, layer norm |
| "what are the training steps" | Flowchart | Forward → loss → backward → update |
| "TCP handshake sequence" | Flowchart | SYN → SYN-ACK → ACK |
| "how does TCP work" | Illustrative | Two endpoints, numbered packets in flight, an ACK returning |
| "explain the Krebs cycle / event loop" | Flowchart | Numbered stages with a return arrow |
| "draw the database schema" | Structural SVG | Table boxes, primary/foreign keys, relationship lines |

# Art and illustration

Use SVG. Same technical rules (viewBox, safe area) but the aesthetic is different:

- Fill the canvas — art should feel rich, not sparse.
- Bold colors: mix ramp classes (`c-blue`, `c-green`, `c-amber`) for variety.
- Art is the one place custom `<style>` color blocks are fine.
- Layer overlapping opaque shapes for depth.
- Organic forms with `<path>` curves, `<ellipse>`, `<circle>`.
- Texture via repetition (parallel lines, dots, hatching) not raster effects.
- Geometric patterns with `<g transform="rotate()">` for radial symmetry.