import assert from "node:assert/strict";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { disposeRoot, tempRootFor, withTempRoot } from "./temp-root.mjs";

test("a passing body leaves its root gone", () => {
  let root = null;
  const value = withTempRoot("tr-pass-", (made) => {
    root = made;
    mkdirSync(path.join(root, "nested/deeper"), { recursive: true });
    writeFileSync(path.join(root, "nested/deeper/f.txt"), "x");
    assert.ok(existsSync(root), "harness: the body must see its own root");
    return "value";
  });
  assert.equal(value, "value", "the seam must not swallow the body's result");
  assert.ok(root);
  assert.equal(existsSync(root), false, "a passing body must not leave its root behind");
});

test("a body that throws still cleans up, and the throw reaches the caller", () => {
  let root = null;
  assert.throws(
    () =>
      withTempRoot("tr-throw-", (made) => {
        root = made;
        writeFileSync(path.join(made, "f.txt"), "x");
        throw new Error("assertion blew up");
      }),
    /assertion blew up/,
  );
  assert.ok(root);
  assert.equal(existsSync(root), false, "a failed body must leak no more than a passing one");
});

test("a failed assertion inside the body leaks nothing either", () => {
  let root = null;
  assert.throws(() =>
    withTempRoot("tr-assert-", (made) => {
      root = made;
      assert.equal(1, 2);
    }),
  );
  assert.equal(existsSync(root), false);
});

test("a test-scoped root is reclaimed by the runner's own after hook", (t) => {
  const root = tempRootFor(t, "tr-after-");
  mkdirSync(path.join(root, "nested"), { recursive: true });
  writeFileSync(path.join(root, "nested/f.txt"), "x");
  // Registered second, so it runs after the seam's hook: the root is gone by the time this reads.
  t.after(() => assert.equal(existsSync(root), false, "a harness root outliving its test is the leak this seam exists for"));
});

test("an already-absent root counts as disposed", () => {
  assert.equal(disposeRoot(path.join(process.cwd(), "no-such-root-anywhere")), true);
});

test("a busy root is retried until the OS releases it", () => {
  const attempts = [];
  const removed = disposeRoot("busy", {
    pauseMs: 0,
    remove: (root, opts) => {
      attempts.push([root, opts]);
      if (attempts.length < 3) throw Object.assign(new Error("busy"), { code: "EBUSY" });
    },
    report: () => assert.fail("a released root must not be reported as leaked"),
  });
  assert.equal(removed, true);
  assert.equal(attempts.length, 3);
  assert.deepEqual(attempts[0][1], { recursive: true, force: true }, "the seam removes a tree, not just a file");
});

test("a root the OS never releases is reported, counted, and never fails the test", () => {
  const leaks = [];
  let calls = 0;
  const removed = disposeRoot("stubborn", {
    retries: 4,
    pauseMs: 0,
    remove: () => {
      calls += 1;
      throw Object.assign(new Error("still open"), { code: "EPERM" });
    },
    report: (root, err) => leaks.push([root, err.code]),
  });
  assert.equal(removed, false);
  assert.equal(calls, 5, "the budget is retries plus the first attempt");
  assert.deepEqual(leaks, [["stubborn", "EPERM"]], "a give-up is announced exactly once");
});

test("an unmotivated error does not burn the retry budget", () => {
  let calls = 0;
  const removed = disposeRoot("odd", {
    pauseMs: 0,
    remove: () => {
      calls += 1;
      throw Object.assign(new Error("read-only"), { code: "EROFS" });
    },
    report: () => {},
  });
  assert.equal(removed, false);
  assert.equal(calls, 1);
});
