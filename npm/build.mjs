import { execFileSync } from "node:child_process";
import { cpSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { publishPackages } from "./publish.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = join(HERE, "..");
const STAGE = join(HERE, ".stage");

// npm optional packages per platform. Cross-target cargo builds and the npm
// binary packaging layout are not wired yet (capability gap): the cargo build
// below produces the host-platform binary only, so the staged per-platform
// packages carry that host artifact as a dry-run placeholder.
const TARGETS = [
  { node: "darwin-arm64", os: "darwin", cpu: "arm64" },
  { node: "darwin-x64", os: "darwin", cpu: "x64" },
  { node: "linux-arm64", os: "linux", cpu: "arm64" },
  { node: "linux-x64", os: "linux", cpu: "x64" },
  { node: "win32-arm64", os: "win32", cpu: "arm64" },
  { node: "win32-x64", os: "win32", cpu: "x64" },
];

const tag = process.argv[2] ?? process.env.GITHUB_REF_NAME;
if (!tag) {
  console.error("usage: node npm/build.mjs <tag>   (e.g. v1.0.0 or npm-v1.0.0)");
  process.exit(1);
}
// npm ships on its own `npm-v*` tag; also accept a bare `v*`.
const version = tag.replace(/^(npm-)?v/, "");
const publish = process.argv.includes("--publish");
const candidateSha = execFileSync("git", ["rev-parse", "HEAD"], {
  cwd: ROOT,
  encoding: "utf8",
}).trim();

rmSync(STAGE, { recursive: true, force: true });
mkdirSync(STAGE, { recursive: true });

// Build the host Rust CLI once; the per-platform stages copy this artifact.
const targetDir = process.env.CARGO_TARGET_DIR || join(ROOT, "target");
const hostExe = process.platform === "win32" ? "reasonix.exe" : "reasonix";
execFileSync("cargo", ["build", "--release", "-p", "reasonix"], {
  cwd: ROOT,
  stdio: "inherit",
});
const hostBinary = join(targetDir, "release", hostExe);

const subPackages = [];
for (const t of TARGETS) {
  const name = `@reasonix/cli-${t.node}`;
  const dir = join(STAGE, `cli-${t.node}`);
  const exe = t.os === "win32" ? "reasonix.exe" : "reasonix";
  mkdirSync(join(dir, "bin"), { recursive: true });

  console.log(`stage ${t.os}/${t.cpu} -> ${name} (host artifact placeholder)`);
  cpSync(hostBinary, join(dir, "bin", exe));

  writeFileSync(
    join(dir, "package.json"),
    `${JSON.stringify(
      {
        name,
        version,
        description: `reasonix prebuilt binary for ${t.node}.`,
        os: [t.os],
        cpu: [t.cpu],
        files: ["bin/"],
        license: "MIT",
        repository: {
          type: "git",
          url: "git+https://github.com/esengine/DeepSeek-Reasonix.git",
        },
        reasonixCandidateSha: candidateSha,
      },
      null,
      2,
    )}\n`,
  );
  subPackages.push({ name, dir });
}

const mainDir = join(STAGE, "reasonix");
mkdirSync(mainDir, { recursive: true });
cpSync(join(HERE, "reasonix", "bin"), join(mainDir, "bin"), { recursive: true });
cpSync(join(ROOT, "README.md"), join(mainDir, "README.md"));

const mainPkg = JSON.parse(
  readFileSync(join(HERE, "reasonix", "package.json"), "utf8"),
);
mainPkg.version = version;
mainPkg.reasonixCandidateSha = candidateSha;
for (const key of Object.keys(mainPkg.optionalDependencies)) {
  mainPkg.optionalDependencies[key] = version;
}
writeFileSync(
  join(mainDir, "package.json"),
  `${JSON.stringify(mainPkg, null, 2)}\n`,
);

if (!publish) {
  console.log(`\nstaged ${version} in ${STAGE} (dry run; pass --publish to publish)`);
  process.exit(0);
}

// Publish every immutable package before advancing the public channel. Recovery
// reuses packages that already prove the same candidate SHA, fills only missing
// packages, and never moves latest/next/canary back to an older version.
publishPackages({
  packages: [...subPackages, { name: "reasonix", dir: mainDir }],
  version,
  candidateSha,
});
