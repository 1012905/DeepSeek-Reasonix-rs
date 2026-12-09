import { describe, expect, it, vi } from "vitest";
import { initialState, reduce, type Item, type SessionEvent, type SessionState } from "./session";

const tools = (s: SessionState) => s.items.filter((i): i is Extract<Item, { t: "tool" }> => i.t === "tool");

const start: SessionEvent = { kind: "turn_started", msgIndex: 1 } as SessionEvent;
const dispatchCall = (startedAt: number, id = "c1"): SessionEvent => ({
  kind: "tool_dispatch",
  tool: { id, name: "bash", args: "{}", readOnly: false, startedAt },
}) as SessionEvent;

describe("stopping the turn from this window", () => {
  it("seals every open call with a frozen clock and marks the turn cancelled", () => {
    vi.useFakeTimers({ now: 1_000 });
    try {
      let s = reduce(initialState, start);
      s = reduce(s, dispatchCall(1_000));
      expect(tools(s).find((i) => i.tool.id === "c1")?.running).toBe(true);

      vi.setSystemTime(8_000);
      s = reduce(s, { kind: "__stopped" } as SessionEvent);

      expect(s.running).toBe(false);
      expect(s.terminal).toEqual({ kind: "cancelled" });
      expect(s.doing).toBe("common.cancelled");
      expect(s.waiting).toEqual({});

      const card = tools(s).find((i) => i.tool.id === "c1")!;
      expect(card.running).toBe(false);
      // The clock froze at the stop instant instead of keeping on counting.
      expect(card.tool.durationMs).toBe(7_000);

      // A second stop seals nothing twice: same frozen time, the same state.
      const again = reduce(s, { kind: "__stopped" } as SessionEvent);
      expect(again).toBe(s);
      expect(tools(again).find((i) => i.tool.id === "c1")?.tool.durationMs).toBe(7_000);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps a duration the call already reported and stamps one only when missing", () => {
    vi.useFakeTimers({ now: 1_000 });
    try {
      let s = reduce(initialState, start);
      s = reduce(s, dispatchCall(1_000, "c1"));
      // This call already reported its own finished time.
      s = reduce(s, {
        kind: "tool_dispatch",
        tool: { id: "c2", name: "read_file", readOnly: false, startedAt: 1_000, durationMs: 2_500 },
      } as SessionEvent);

      vi.setSystemTime(6_000);
      s = reduce(s, { kind: "__stopped" } as SessionEvent);

      expect(tools(s).find((i) => i.tool.id === "c1")!.tool.durationMs).toBe(5_000);
      expect(tools(s).find((i) => i.tool.id === "c2")!.tool.durationMs).toBe(2_500);
    } finally {
      vi.useRealTimers();
    }
  });
});
