import type { VersionEntry, VersionHub } from "./version";

const DAY = 24 * 60 * 60_000;

// Fixed offsets rather than literal dates: the panel renders a row's age as
// "today"/"yesterday"/"n days ago"/a date, and a fixture frozen at one instant
// stops reaching the later arms the moment it is read.
const ago = (days: number): string => new Date(Date.now() - days * DAY).toISOString();

const row = (
  version: string,
  days: number,
  hasNotes: boolean,
  over: Partial<VersionEntry> = {},
): VersionEntry => ({
  version,
  tag: `studio-v${version}`,
  publishedAt: ago(days),
  hasNotes,
  current: false,
  older: false,
  ...over,
});

// Newest first, one release ahead, the running build, and four behind it: past
// the third older row the panel folds the list into a "show n earlier" button,
// so the history has to be longer than what it shows to exercise that fold.
function history(): VersionEntry[] {
  return [
    row("2.21.0", 0, true),
    row("2.20.0", 9, true, { current: true }),
    row("2.19.1", 26, false, { older: true }),
    row("2.19.0", 44, true, { older: true }),
    row("2.18.4", 71, true, { older: true }),
    row("2.18.3", 96, false, { older: true }),
  ];
}

// A tab's own sessionStorage picks which published release the panel is looking
// at, so a dev page can show a withdrawal or a hold without a kernel that
// produced one — the knob mock_feedback.ts uses for its refusals, same shape.
const HUB = "rx-mock-versions-hub";

function shape(): string {
  try {
    return sessionStorage.getItem(HUB) ?? "";
  } catch {
    return "";
  }
}

export function mockVersionHub(): VersionHub {
  const hub: VersionHub = {
    current: "2.20.0",
    pinned: "",
    stalePin: false,
    latest: "2.21.0",
    newer: true,
    versions: history(),
  };
  if (shape() === "withdrawn") {
    return {
      ...hub,
      withdrawn: { version: "2.21.0", reason: "the installer does not verify on Windows ARM" },
    };
  }
  if (shape() === "stale-pin") {
    return { ...hub, pinned: "2.21.0", stalePin: true };
  }
  return hub;
}
