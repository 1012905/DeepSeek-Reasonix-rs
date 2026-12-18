import test from "node:test";
import assert from "node:assert/strict";
import { effortsOf } from "../dist/rpc/model.js";
import { baseModel, normalizeModel, sameModel } from "../dist/sessions/state.js";

const model = (providerID, id, variant) => ({ providerID, id, variant });

test("levels lead with the default and drop blank or duplicate variants", () => {
  assert.deepEqual(effortsOf({ variants: [{ id: "low" }, { id: "high" }, { id: "low" }] }), [
    "default",
    "low",
    "high",
  ]);
  assert.deepEqual(effortsOf({ variants: [] }), []);
  assert.deepEqual(effortsOf({ variants: [{ id: " " }, { id: "default" }] }), []);
});

test("the default variant is not an explicit level", () => {
  assert.deepEqual(normalizeModel(model("opencode", "m", "default")), baseModel(model("opencode", "m")));
  assert.deepEqual(normalizeModel(model("opencode", "m", "high")).variant, "high");
});

test("a level change counts as a different model", () => {
  const picked = model("opencode", "m", "high");
  assert.equal(sameModel(model("opencode", "m", "high"), picked), true);
  assert.equal(sameModel(model("opencode", "m"), picked), false);
  // 事件里回来的 `default` 等同于没设过档位
  assert.equal(sameModel(model("opencode", "m", "default"), model("opencode", "m")), true);
});
