import assert from "node:assert/strict";
import test from "node:test";

import { toGoalState } from "../dist/opencode/goal.js";

const state = (overrides = {}) => ({
  id: "g-1",
  objective: "把契约收掉",
  status: "active",
  rounds: 3,
  maxRounds: 50,
  boot: "boot-1",
  updatedAt: 1,
  ...overrides,
});

test("active goal keeps rounds as its progress", () => {
  const goal = toGoalState(state());
  assert.equal(goal.id, "g-1");
  assert.equal(goal.phase, "active");
  assert.deepEqual(goal.progress, { kind: "rounds", started: 3, max: 50 });
  assert.equal(goal.reason, undefined);
});

test("paused and complete map straight through with their reason", () => {
  const paused = toGoalState(state({ status: "paused", reason: "Not making progress: same failure" }));
  assert.equal(paused.phase, "paused");
  assert.equal(paused.reason, "Not making progress: same failure");
  const complete = toGoalState(state({ status: "complete", reason: "done" }));
  assert.equal(complete.phase, "complete");
});

test("a missing or unknown status falls back to active", () => {
  assert.equal(toGoalState(state({ status: "weird" })).phase, "active");
  assert.equal(toGoalState(state({ status: undefined })).phase, "active");
});

test("no state is no goal", () => {
  assert.equal(toGoalState(null), null);
  assert.equal(toGoalState(undefined), null);
  assert.equal(toGoalState({}), null, "没有 id 就不算目标");
});

test("a missing maxRounds leaves the round budget open", () => {
  const goal = toGoalState(state({ maxRounds: undefined }));
  assert.deepEqual(goal.progress, { kind: "rounds", started: 3 });
});
