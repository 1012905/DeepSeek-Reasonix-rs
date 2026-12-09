// Bounded render window for the transcript. The full group list stays in state;
// only the groups overlapping the viewport plus an overscan band are mounted, so
// a 5000-message transcript keeps a fixed DOM footprint regardless of depth.

export const DEFAULT_ROW_PX = 120;
export const OVERSCAN_GROUPS = 6;
const FALLBACK_VIEWPORT_PX = 800;

export interface RenderWindow {
  start: number;
  end: number;
  topPad: number;
  bottomPad: number;
}

export function windowFor(
  count: number,
  scrollTop: number,
  viewportPx: number,
  rowPx: number = DEFAULT_ROW_PX,
  overscan: number = OVERSCAN_GROUPS,
): RenderWindow {
  if (count <= 0) return { start: 0, end: 0, topPad: 0, bottomPad: 0 };
  const viewport = viewportPx > 0 ? viewportPx : FALLBACK_VIEWPORT_PX;
  const first = Math.max(0, Math.floor(scrollTop / rowPx) - overscan);
  const last = Math.min(count, Math.ceil((scrollTop + viewport) / rowPx) + overscan);
  const start = Math.min(first, count);
  const end = Math.max(start, Math.min(last, count));
  return {
    start,
    end,
    topPad: start * rowPx,
    bottomPad: (count - end) * rowPx,
  };
}

// Upper bound on mounted groups for a transcript of `count` groups. The test
// that proves the DOM footprint does not grow with history length checks the
// mounted count against this bound.
export function maxMountedGroups(
  count: number,
  viewportPx: number = FALLBACK_VIEWPORT_PX,
  rowPx: number = DEFAULT_ROW_PX,
  overscan: number = OVERSCAN_GROUPS,
): number {
  if (count <= 0) return 0;
  const viewportRows = Math.ceil(viewportPx / rowPx);
  return Math.min(count, viewportRows + overscan * 2);
}
