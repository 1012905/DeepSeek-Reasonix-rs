// Stage the Markdown the site renders, from the refs that own it, so a build
// from a bare checkout produces the bytes the Pages workflow produces. Reads
// objects this clone already holds and fetches nothing; a source that is absent
// is an error, never a skipped file.
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';
import { SEED_REF, contentInputs } from './content-manifest.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const siteRoot = path.resolve(here, '..');

const USAGE = `Usage: node scripts/stage-content.mjs [options]

  --live <ref[@checkout]>   source for the docs a live ref carries   (default origin/main)
  --seed <ref[@checkout]>   source for the docs no live ref carries (default ${SEED_REF})
  --repo-root <path>        where docs/ and release-notes/ are written (default: this checkout)
  --check                   report what differs from the refs and exit 1, write nothing
  --help                    this text

An @checkout is a directory holding that ref's object store, resolved against the
current directory; the Pages workflow points both sources at its sparse checkouts.
Overrides: SITE_CONTENT_LIVE, SITE_CONTENT_SEED. No network access.`;

function fail(message) {
  console.error(`stage-content: ${message}`);
  process.exit(1);
}

const OPTIONS = { '--live': 'live', '--seed': 'seed', '--repo-root': 'repoRoot' };

function parseArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i += 1) {
    const flag = argv[i];
    if (flag === '--help' || flag === '-h') {
      console.log(USAGE);
      process.exit(0);
    }
    if (flag === '--check') {
      out.check = true;
      continue;
    }
    const value = argv[i + 1];
    if (!Object.hasOwn(OPTIONS, flag) || value === undefined) {
      console.log(USAGE);
      fail(`unrecognised argument: ${flag}`);
    }
    out[OPTIONS[flag]] = value;
    i += 1;
  }
  return out;
}

const args = parseArgs(process.argv.slice(2));
const repoRoot = path.resolve(args.repoRoot || path.resolve(siteRoot, '..'));

// A bare ref reads this checkout; `ref@dir` reads another object store, which is
// how CI hands the script its two sparse checkouts.
function sourceOf(raw, fallback, envName) {
  const spec = raw || process.env[envName] || fallback;
  const at = spec.indexOf('@');
  const ref = at === -1 ? spec : spec.slice(0, at);
  const dir = at === -1 ? repoRoot : path.resolve(process.cwd(), spec.slice(at + 1));
  if (!existsSync(dir)) fail(`${envName}: no such checkout directory: ${dir}`);
  return { ref: ref || 'HEAD', dir };
}

const live = sourceOf(args.live, 'origin/main', 'SITE_CONTENT_LIVE');
const seed = sourceOf(args.seed, SEED_REF, 'SITE_CONTENT_SEED');

function git(source, args_, encoding = 'buffer') {
  try {
    return execFileSync('git', ['-c', 'protocol.file.allow=always', '-C', source.dir, ...args_], {
      encoding,
      maxBuffer: 64 * 1024 * 1024,
    });
  } catch (error) {
    fail(`git ${args_.join(' ')} in ${source.dir}: ${String(error.stderr || error.message).trim()}`);
  }
}

const releaseLine = JSON.parse(
  readFileSync(path.join(siteRoot, 'src', 'data', 'release-line.json'), 'utf8'),
);
const inputs = contentInputs(releaseLine.list.map((entry) => entry.version));
const plan = [
  ['live', live, inputs.live],
  ['seed', seed, inputs.seed],
];

const tracked = new Map();
for (const [label, source, paths] of plan) {
  try {
    execFileSync('git', ['-C', source.dir, 'cat-file', '-e', `${source.ref}^{commit}`], { stdio: 'ignore' });
  } catch {
    fail(
      `${label} source ${source.ref} is not in the object store ${source.dir}; this script never fetches, so ` +
        (source.ref === SEED_REF ? `run \`git fetch --depth=1 origin ${SEED_REF}\` first` : 'fetch the branch first'),
    );
  }
  const names = git(
    source,
    ['ls-tree', '-r', '--name-only', source.ref, '--', 'docs', 'release-notes'],
    'utf8',
  )
    .split('\n')
    .filter((name) => name.endsWith('.md'));
  const present = new Set(names);
  if (!names.length) fail(`${label} source ${source.ref} carries no Markdown under docs/ or release-notes/`);
  const absent = paths.filter((p) => !present.has(p));
  if (absent.length) fail(`${label} source ${source.ref} (object store ${source.dir}) does not carry: ${absent.join(', ')}`);
  tracked.set(label, present);
}

// The defect this guards: a seed copy of a document the live ref owns silently
// replaces it, so the site renders a fork while the repository ships the original.
for (const p of inputs.seed) {
  if (tracked.get('live').has(p)) fail(`the live source carries ${p}; a seed copy would overwrite the document main owns`);
}

let written = 0;
let current = 0;
const drift = [];
for (const [, source, paths] of plan) {
  for (const p of paths) {
    const blob = git(source, ['show', `${source.ref}:${p}`]);
    if (!blob.length) fail(`${source.ref}:${p} is an empty blob`);
    const target = path.join(repoRoot, p);
    if (existsSync(target) && readFileSync(target).equals(blob)) {
      current += 1;
      continue;
    }
    if (args.check) {
      drift.push(p);
      continue;
    }
    mkdirSync(path.dirname(target), { recursive: true });
    writeFileSync(target, blob);
    written += 1;
  }
}

const provenance = plan
  .map(([label, source]) => `${label}=${git(source, ['rev-parse', '--short', source.ref], 'utf8').trim()}`)
  .join(' ');
if (args.check) {
  if (drift.length) fail(`--check: ${drift.length} file(s) differ from ${provenance}: ${drift.join(', ')}`);
  console.log(`stage-content: ${current} file(s) match ${provenance}`);
  process.exit(0);
}
console.log(`content: ${written} file(s) staged, ${current} already current (${provenance})`);
