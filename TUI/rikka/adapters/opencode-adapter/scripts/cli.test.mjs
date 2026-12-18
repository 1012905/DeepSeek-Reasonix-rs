import assert from "node:assert/strict";
import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { serviceCommand } from "../dist/opencode/cli.js";

function directory() {
  return mkdtempSync(join(tmpdir(), "opencode-cli-"));
}

function touch(directory, name, mode = 0o755) {
  const file = join(directory, name);
  writeFileSync(file, "");
  chmodSync(file, mode);
  return file;
}

test("windows .cmd shim goes through cmd.exe", () => {
  const root = directory();
  try {
    // 用户名带空格时垫片路径也会带空格，这条必须扛住
    const dir = join(root, "Program Files");
    mkdirSync(dir);
    const shim = touch(dir, "opencode.cmd");
    const command = serviceCommand({
      env: { PATH: dir, ComSpec: "C:\\Windows\\system32\\cmd.exe" },
      platform: "win32",
    });
    assert.deepEqual(command, [
      "C:\\Windows\\system32\\cmd.exe",
      "/d",
      "/s",
      "/c",
      "call",
      shim,
      "serve",
      "--service",
    ]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("windows exe is spawned directly", () => {
  const dir = directory();
  try {
    const exe = touch(dir, "opencode.exe");
    assert.deepEqual(serviceCommand({ env: { PATH: dir }, platform: "win32" }), [
      exe,
      "serve",
      "--service",
    ]);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test(
  "unix binary is spawned directly and needs the execute bit",
  // Windows 上的路径带盘符，按 ":" 切不出 POSIX PATH，只能在 POSIX 上验
  { skip: process.platform === "win32" ? "POSIX PATH only" : false },
  () => {
    const dir = directory();
    try {
      const runnable = touch(dir, "opencode");
      assert.deepEqual(serviceCommand({ env: { PATH: `/nowhere:${dir}` }, platform: "linux" }), [
        runnable,
        "serve",
        "--service",
      ]);
      chmodSync(runnable, 0o644);
      assert.throws(
        () => serviceCommand({ env: { PATH: dir }, platform: "linux" }),
        /opencode CLI is not on PATH/,
      );
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

test("windows reads Path as well and skips empty entries", () => {
  const dir = directory();
  try {
    const exe = touch(dir, "opencode.exe");
    assert.deepEqual(serviceCommand({ env: { Path: `;${dir};` }, platform: "win32" }), [
      exe,
      "serve",
      "--service",
    ]);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("missing CLI says so instead of failing to spawn", () => {
  const dir = directory();
  try {
    assert.throws(
      () => serviceCommand({ env: { PATH: dir }, platform: "win32" }),
      /opencode CLI is not on PATH/,
    );
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
