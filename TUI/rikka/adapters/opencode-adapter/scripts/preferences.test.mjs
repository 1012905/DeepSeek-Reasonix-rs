import test from "node:test";
import assert from "node:assert/strict";
import { recentModels } from "../dist/opencode/preferences.js";

test("reads providerID/modelID pairs from recent", () => {
  const value = {
    recent: [
      { providerID: "deveco", modelID: "GLM-5.3" },
      { providerID: "opencode", modelID: "deepseek-v4.1-flash-free" },
    ],
    favorite: [],
  };
  assert.deepEqual(recentModels(value), [
    { providerID: "deveco", id: "GLM-5.3" },
    { providerID: "opencode", id: "deepseek-v4.1-flash-free" },
  ]);
});

test("drops malformed entries and unknown documents", () => {
  assert.deepEqual(recentModels(undefined), []);
  assert.deepEqual(recentModels({ recent: "nope" }), []);
  assert.deepEqual(
    recentModels({
      recent: [null, 3, {}, { providerID: "a" }, { modelID: "b" }, { providerID: "", modelID: "b" }],
    }),
    [],
  );
});
