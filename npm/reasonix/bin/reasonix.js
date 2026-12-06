#!/usr/bin/env node
const { spawnSync } = require("node:child_process");

const pkg = `@reasonix/cli-${process.platform}-${process.arch}`;
const exe = `reasonix${process.platform === "win32" ? ".exe" : ""}`;

let binary;
try {
  binary = require.resolve(`${pkg}/bin/${exe}`);
} catch {
  console.error(
    `reasonix-rs: no prebuilt binary for ${process.platform}-${process.arch}.\n` +
      `This npm channel is not published yet; download the CLI archive from\n` +
      `  https://github.com/1012905/DeepSeek-Reasonix-rs/releases`,
  );
  process.exit(1);
}

const res = spawnSync(binary, process.argv.slice(2), { stdio: "inherit" });
if (res.error) throw res.error;
process.exit(res.status === null ? 1 : res.status);
