import { expect, test } from "@playwright/test";
import { installBootScript, settle, skipGuide } from "./harness";

// Layout guard for the composer status row. The photographed defect: the row
// sat flush against the card's bottom border (measured clearance 0px, glyph
// rows overlapping the border pixels) and, in a narrow card above the 1200px
// viewport breakpoint, wrapped to a second line. These tests measure real
// boxes: the row must stay one line, inside the card, with every figure
// unclipped — at the widest default column, in a dock-narrowed card, and with
// deliberately long figures (5-digit tok/s, two currency buckets, `—` unknown).

interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
  bottom: number;
  right: number;
}

async function measure(page: import("@playwright/test").Page) {
  return page.evaluate(() => {
    const pick = (sel: string): Box | null => {
      const el = document.querySelector(sel);
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return { x: r.x, y: r.y, width: r.width, height: r.height, bottom: r.bottom, right: r.right };
    };
    const figures = Array.from(
      document.querySelectorAll(".compose .statusbar b, .compose .statusbar .sb-eye"),
    )
      .map((el) => {
        const r = (el as HTMLElement).getBoundingClientRect();
        return {
          text: (el as HTMLElement).textContent ?? "",
          x: r.x,
          right: r.right,
          bottom: r.bottom,
          visible: r.width > 0 && r.height > 0,
          clipped: (el as HTMLElement).scrollWidth > (el as HTMLElement).clientWidth + 1,
        };
      })
      .filter((f) => f.visible);
    return { compose: pick(".compose"), statusbar: pick(".compose .statusbar"), figures };
  });
}

async function bootZh(page: import("@playwright/test").Page, width: number, height = 900) {
  await page.setViewportSize({ width, height });
  // The photographed case is the zh label set; the harness pins lang=en, and
  // init scripts run in insertion order, so the override installs after it.
  await installBootScript(page, "light", { configured: true });
  await page.addInitScript(() => {
    try {
      localStorage.setItem("rx-lang", "zh");
    } catch {
      /* storage unavailable: defaults stand */
    }
  });
  await page.goto("/", { waitUntil: "domcontentloaded" });
  await settle(page);
  await skipGuide(page);
}

function expectInsideCard(
  label: string,
  compose: Box | null,
  statusbar: Box | null,
  figures: { text: string; x: number; right: number; bottom: number; clipped: boolean }[],
) {
  expect(compose, label).not.toBeNull();
  expect(statusbar, label).not.toBeNull();
  // One line: the figures are ~15px tall; a wrapped row measured 41px.
  expect(statusbar!.height, `${label}: single line`).toBeLessThanOrEqual(24);
  // Fully inside the card: real clearance under the row (the flush layout
  // measured 0 and the border pixels cut the line box) and side insets that
  // keep the row off the rounded corners.
  expect(compose!.bottom - statusbar!.bottom, `${label}: bottom clearance`).toBeGreaterThanOrEqual(6);
  expect(statusbar!.x - compose!.x, `${label}: left inset`).toBeGreaterThanOrEqual(4);
  expect(compose!.right - statusbar!.right, `${label}: right inset`).toBeGreaterThanOrEqual(4);
  for (const figure of figures) {
    expect(figure.bottom, `${label}: ${figure.text} above border`).toBeLessThanOrEqual(compose!.bottom - 6);
    expect(figure.x, `${label}: ${figure.text} past the corner`).toBeGreaterThanOrEqual(compose!.x + 4);
    expect(figure.right, `${label}: ${figure.text} inside the card`).toBeLessThanOrEqual(compose!.right - 4);
    expect(figure.clipped, `${label}: ${figure.text} not truncated`).toBe(false);
  }
}

test("status bar row sits one line inside the composer card at the default column", async ({
  page,
}) => {
  test.setTimeout(120_000);
  for (const width of [1680, 1240]) {
    await bootZh(page, width);
    const m = await measure(page);
    console.log("SBMEASURE " + width + " " + JSON.stringify(m));
    expectInsideCard(`viewport ${width}`, m.compose, m.statusbar, m.figures);
  }
});

test("status bar row stays inside a dock-narrowed card with long figures", async ({ page }) => {
  test.setTimeout(120_000);
  // Above the 1200px viewport breakpoint, so all five figures are on the row;
  // the card is pinned narrow the way an open side dock leaves it.
  await bootZh(page, 1240);
  const pin = async (cardWidth: number) => {
    await page.evaluate((w) => {
      const el = document.querySelector(".compose");
      if (el) (el as HTMLElement).style.width = `${w}px`;
    }, cardWidth);
    await page.evaluate(async () => {
      await new Promise((resolve) =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolve(null))),
      );
    });
  };
  const injectLongFigures = () =>
    page.evaluate(() => {
      const set = (sel: string, text: string) => {
        const el = document.querySelector(sel);
        if (el) el.textContent = text;
      };
      // 5-digit tok/s, an unsplit `—` cache, a four-digit turn count and two
      // currency buckets for the session cost — the widest figures the row
      // can be handed. Semantics unchanged: `—` stays `—`, buckets stay apart.
      set(".sb-speed b", "12345.6");
      set(".sb-cache b", "—");
      set(".sb-turns b", "12345");
      set(".sb-cost b", "¥1234.56  ·  $1234.56");
    });

  // A card wide enough to keep all five figures: the row must not wrap and no
  // figure may be cut, so labels take the squeeze instead.
  await pin(560);
  await injectLongFigures();
  let m = await measure(page);
  console.log("SBMEASURE card560-long " + JSON.stringify(m));
  expect(m.figures.length, "all five figures plus the eye are on the row").toBe(6);
  expectInsideCard("card 560px, long figures", m.compose, m.statusbar, m.figures);

  // Below the card-keyed tier the three overview-owned figures hide (the same
  // set the viewport tier hides) and what remains still clears the border.
  await pin(480);
  m = await measure(page);
  console.log("SBMEASURE card480 " + JSON.stringify(m));
  expect(m.figures.length, "speed, cache and turns collapse with the card").toBe(3);
  expectInsideCard("card 480px", m.compose, m.statusbar, m.figures);
});
