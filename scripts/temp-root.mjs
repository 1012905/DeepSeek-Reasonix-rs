import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

// Windows keeps a directory busy while a spawned child — git, tar, a stub server — still holds a
// handle on it, and rmSync's `force` forgives only ENOENT. Anything else in that set is the OS
// saying "later", so the removal is retried rather than trusted or hidden.
const BUSY_CODES = new Set(["EBUSY", "EPERM", "EACCES", "ENOTEMPTY", "EBADF"]);
const RETRIES = 10;
const PAUSE_MS = 50;

/**
 * Runs `body` in a fresh temp root and disposes of the root whether the body returned, failed an
 * assertion, or threw. Returns whatever the body returns.
 */
export function withTempRoot(prefix, body) {
  const root = mkdtempSync(path.join(tmpdir(), prefix));
  try {
    return body(root);
  } finally {
    disposeRoot(root);
  }
}

/**
 * A root owned by the surrounding test rather than by a block, for a harness whose result outlives
 * the call that builds it. The runner's own after hook disposes of it whether the test passed,
 * failed, or threw.
 */
export function tempRootFor(t, prefix) {
  const root = mkdtempSync(path.join(tmpdir(), prefix));
  t.after(() => disposeRoot(root));
  return root;
}

/**
 * Removes `root`, retrying while the OS still holds it, and returns whether it went. A root that
 * survives every retry is named on stderr: a give-up read as a cleanup would be worse than the
 * leak, and throwing over a directory the OS will not release would fail a test that passed.
 */
export function disposeRoot(root, { retries = RETRIES, pauseMs = PAUSE_MS, remove = rmSync, report = announceLeak } = {}) {
  for (let attempt = 0; ; attempt += 1) {
    try {
      remove(root, { recursive: true, force: true });
      return true;
    } catch (err) {
      if (err.code === "ENOENT") return true;
      if (!BUSY_CODES.has(err.code) || attempt >= retries) {
        report(root, err);
        return false;
      }
      sleep(pauseMs);
    }
  }
}

function announceLeak(root, err) {
  process.stderr.write(`temp-root: ${root} survived disposal (${err.code ?? err.message})\n`);
}

function sleep(ms) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}
