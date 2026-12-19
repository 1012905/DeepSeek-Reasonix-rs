import { describe, expect, it } from "vitest";
import { EN } from "./en";
import { MESSAGES } from "./msg";

// One concept, one English word, across both catalogue layers. i18n.test.ts and
// msg.test.ts already hold key parity, placeholder parity, coverage, dedup and
// dead-key removal; none of them notice that 会话 reads "session" in 484 strings
// and "conversation" in 137. Terminology is the half of the copy standard a taste
// review cannot hold, so it is ratcheted here the way xtask/lint-baseline.json
// ratchets Rust debt: the recorded number is a ceiling that only shrinks.

// A row names one recurring Chinese term, the canonical English it must land on,
// the competing rendering to count, and the number allowed today. Bumping a
// budget needs the drift argued in the PR; a lowered count fails until the budget
// follows, so the ceiling tracks the fixes instead of freezing at day one.
const GLOSSARY: { zh: string; want: string; avoid: RegExp; budget: number }[] = [
  { zh: "会话", want: "session", avoid: /\bconversations?\b/i, budget: 137 },
  { zh: "供应商", want: "provider", avoid: /\bvendors?\b/i, budget: 14 },
  { zh: "服务商", want: "provider", avoid: /\bvendors?\b/i, budget: 2 },
];

// EN is keyed by the Chinese source; a MESSAGES entry carries zh beside en, so
// both layers reduce to the same {zh, en} shape for counting.
const SHIPPED: { zh: string; en: string }[] = [
  ...Object.entries(EN).map(([zh, en]) => ({ zh, en })),
  ...Object.values(MESSAGES).map((m) => ({ zh: m.zh, en: m.en })),
];

describe("UI terminology", () => {
  for (const row of GLOSSARY) {
    it(`keeps "${row.zh}" on one English word ("${row.want}")`, () => {
      const off = SHIPPED.filter((r) => r.zh.includes(row.zh) && row.avoid.test(r.en));
      const n = off.length;
      if (n > row.budget) {
        const sample = off.slice(0, 8).map((r) => `  "${r.en.slice(0, 70)}"`).join("\n");
        expect.fail(`"${row.zh}" rendered as the competing word in ${n} strings, over the budget of ${row.budget}:\n${sample}`);
      }
      // The ceiling tracks reality downward: a fix must lower the budget in the
      // same change, or the ratchet silently lets the next drift back in.
      if (n < row.budget) {
        expect.fail(`"${row.zh}" drift shrank to ${n}; lower this row's budget from ${row.budget} to ${n} in terminology.test.ts`);
      }
      expect(n).toBe(row.budget);
    });
  }

  it("covers the recurring terms it claims to", () => {
    // A term nobody wrote is a stale row, not a passing guard: it would report a
    // clean budget while the catalogue says nothing it can see.
    for (const row of GLOSSARY) {
      expect(SHIPPED.some((r) => r.zh.includes(row.zh)), `${row.zh}: no shipped string uses this term`).toBe(true);
    }
  });
});
