// Drift sentinel for Studio's update channel.
//
// The channel is one address spelled in five places: `CATALOG_URL` and `INDEX_URL`
// (compiled into every client), `ALLOWED_HOSTS` (which must admit the host those two
// name or every fetch dies with `update.host_rejected`), the `studio-update-channel.sh`
// defaults that write it, and every workflow that exports `CHANNEL_BRANCH`. Nothing
// compiled ties the five together, so a single-sided edit stays invisible until an
// installed client cannot reach the channel. That is exactly the failure hit on
// 2026-12-18: `raw.githubusercontent.com` was missing from the allow-list, and a
// person found it, not a test.
//
// The rule this file holds itself to: never retype the channel address here. Each
// expectation is parsed out of one of the sources, or asked of the publish script by
// running its own `url` verb. A copy that drifts cannot drift alongside the source it
// was supposed to be checking.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import test from "node:test";
import { fileURLToPath } from "node:url";

const read = (rel) => readFileSync(new URL(rel, import.meta.url), "utf8");

const manifestRs = read("../Core/crates/serve/src/updater/manifest.rs");
const indexRs = read("../Core/crates/serve/src/updater/index.rs");
const transportRs = read("../Core/crates/serve/src/updater/transport.rs");
const channelScriptPath = fileURLToPath(new URL("../scripts/studio-update-channel.sh", import.meta.url));
const channelScript = read("../scripts/studio-update-channel.sh");
const indexScript = read("../scripts/studio-versions-index.sh");
const workflowDir = new URL("../.github/workflows/", import.meta.url);
const workflow = (name) => read(`../.github/workflows/${name}.yml`);
// Bare names, as ci-automation.test.mjs spells them; `workflow()` adds the suffix.
const workflowNames = () =>
  readdirSync(workflowDir)
    .filter((name) => name.endsWith(".yml"))
    .map((name) => name.slice(0, -".yml".length))
    .sort();

// Copied from ci-automation.test.mjs, where the same shapes are load-bearing: a job's
// body is everything from its two-space key to the next one, and a step block starts
// at six spaces with a dash. Checking inside the step that needs a guarantee is what
// stops a remark quoting the command from satisfying it.
const job = (text, id) => {
  const start = text.indexOf(`\n  ${id}:`);
  assert.ok(start > 0, `workflow has no job ${id}`);
  const rest = text.slice(start + 1);
  const m = rest.slice(1).match(/\n {2}[a-zA-Z-]+:/);
  return m ? rest.slice(0, m.index + 1) : rest;
};
const stepsOf = (body) =>
  body.split(/\r?\n(?= {6}- )/).filter((step) => step.startsWith("      - "));
// YAML and shell quoting, line folding and backslash continuation are cosmetic: the
// same fetch or the same banned token can be written several ways and still reach the
// runner intact. Stripping the decoration leaves one spelling for a ban to catch.
const flattened = (text) => text.replace(/[\s"'`\\]/g, "");
// Comment lines are the prose that explains why the channel is a branch and not a
// release. Prose is allowed to name the dead — see the retired-catalog test for the
// scope that ban.
const code = (text) =>
  text
    .split(/\r?\n/)
    .filter((line) => !/^\s*#/.test(line))
    .join("\n");
const escape = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
// A ban on a whole file reads better through assert.ok than assert.doesNotMatch: the
// latter prints the entire workflow as `actual`, which buries the sentence that names
// the drift. Same rule, reported in one line.
const ban = (text, pattern, message) => assert.ok(!pattern.test(text), `${message} (matched /${pattern.source}/)`);

/**
 * The value of a `pub const NAME: &str = "…";` in Rust source.
 *
 * Read by scanning the literal rather than matching a line: the declaration is wrapped
 * after the `=` in `manifest.rs` today, and a longer address will fold with a trailing
 * backslash the way the fixture in `index.rs` does. A mention inside a comment or an
 * assertion is not a declaration, so only `pub const` counts.
 */
function rustStrConst(text, name) {
  const decl = new RegExp(`pub const ${escape(name)}\\s*:\\s*&str\\s*=`);
  const found = text.match(new RegExp(decl.source, "g")) ?? [];
  assert.equal(found.length, 1, `${name} is not declared exactly once as a &str constant`);
  let i = text.indexOf(found[0]) + found[0].length;
  while (/\s/.test(text[i])) i += 1;
  assert.equal(text[i], '"', `${name} is not assigned a string literal`);
  let value = "";
  for (i += 1; i < text.length; i += 1) {
    const char = text[i];
    if (char === '"') {
      assert.match(text.slice(i + 1), /^\s*;/, `${name} is not a single literal terminated by ;`);
      return value;
    }
    if (char !== "\\") {
      value += char;
      continue;
    }
    const next = text[i + 1];
    if (next === "\n") {
      // Rust's line fold swallows the newline and the next line's leading whitespace.
      i += 1;
      while (/\s/.test(text[i + 1])) i += 1;
      continue;
    }
    value += next;
    i += 1;
  }
  return assert.fail(`${name} has an unterminated string literal`);
}

/** Splits a channel address into the four coordinates that have to agree. */
function channelAddress(url, where) {
  let parsed;
  try {
    parsed = new URL(url);
  } catch {
    return assert.fail(`${where} is not an absolute URL: ${url}`);
  }
  assert.equal(parsed.protocol, "https:", `${where} must be read over https: ${url}`);
  const segments = parsed.pathname.split("/").filter(Boolean);
  assert.equal(
    segments.length,
    4,
    `${where} is not <host>/<owner>/<repo>/<branch>/<document>: ${url}`,
  );
  return {
    raw: url,
    host: parsed.host,
    repo: segments.slice(0, 2).join("/"),
    branch: segments[2],
    doc: segments[3],
    root: `https://${parsed.host}/${segments.slice(0, 3).join("/")}`,
  };
}

/**
 * Every `${VAR:-default}` an assignment binds, keyed by the variable it lands in.
 *
 * This is how both channel scripts state a coordinate: the default is what a run gets
 * when nobody exports the variable, so it is the value the compiled client has to
 * match, not whatever one workflow happens to override.
 */
function shellDefaults(text) {
  const found = {};
  for (const m of text.matchAll(/(\w+)="\$\{([A-Z_]+):-([^"'{}]+)\}"/g)) found[m[1]] = m[3];
  return found;
}

const channel = shellDefaults(channelScript);
for (const key of ["branch", "repo", "raw_host"]) {
  assert.ok(channel[key], `studio-update-channel.sh no longer defaults ${key} in one assignment`);
}

/** The address `public_url()` prints for `file`, produced by running the script. */
function publishedUrl(file) {
  const run = spawnSync("bash", [channelScriptPath, "url", file], {
    encoding: "utf8",
    // Emptied, not deleted: `${VAR:-default}` falls back on unset *or* empty, and the
    // runner exports GITHUB_REPOSITORY for the repository the workflow happens to be
    // running in — which on a fork PR is not the one the shipped client reads.
    env: { ...process.env, GITHUB_REPOSITORY: "", CHANNEL_BRANCH: "", RAW_HOST: "" },
  });
  assert.equal(run.status, 0, `studio-update-channel.sh url ${file} failed: ${run.stderr}`);
  return run.stdout.trim();
}

// The document names, from the writers rather than from memory: the catalog is the
// file the release hands to `publish`, the index is the asset the merge script
// defaults to. A rename on one side of either pair is the drift being watched for.
const catalogDocs = [...new Set(
  [...code(workflow("release-studio-tauri")).matchAll(/studio-update-channel\.sh publish \S+ ([\w.-]+)/g)]
    .map((m) => m[1]),
)];
assert.equal(
  catalogDocs.length,
  1,
  `the Studio release publishes ${catalogDocs.length} channel documents by name, expected one: ${catalogDocs.join(", ") || "none"}`,
);
const catalogDoc = catalogDocs[0];
const indexDoc = shellDefaults(indexScript).asset;
assert.ok(indexDoc, "studio-versions-index.sh no longer defaults the index document in one assignment");

const catalogUrl = rustStrConst(manifestRs, "CATALOG_URL");
const indexUrl = rustStrConst(indexRs, "INDEX_URL");
const catalog = channelAddress(catalogUrl, "CATALOG_URL");
const rollback = channelAddress(indexUrl, "INDEX_URL");

// A workflow touches the channel when it invokes one of the two scripts that own the
// address. Discovered, so a third publisher falls under the same rule the day it is
// added rather than the day someone remembers to extend a list.
const touchesChannel = /studio-(update-channel|versions-index)\.sh/;
const channelWorkflows = workflowNames().filter((name) =>
  touchesChannel.test(workflow(name)),
);

test("the two Rust channel constants address one channel and differ only in document name", () => {
  // One channel, two documents: the client that reads the catalog must read the
  // rollback index from the same place, or a version offered from one is unverifiable
  // through the other.
  assert.equal(rollback.host, catalog.host, "INDEX_URL and CATALOG_URL are served from different hosts");
  assert.equal(rollback.repo, catalog.repo, "INDEX_URL and CATALOG_URL name different repositories");
  assert.equal(rollback.branch, catalog.branch, "INDEX_URL and CATALOG_URL read different branches");
  assert.equal(rollback.root, catalog.root, "INDEX_URL and CATALOG_URL have different channel roots");
  assert.notEqual(rollback.doc, catalog.doc, "both constants address the same document");
  // …and each names the document its writer actually publishes.
  assert.equal(catalog.doc, catalogDoc, `CATALOG_URL reads ${catalog.doc}, the release publishes ${catalogDoc}`);
  assert.equal(rollback.doc, indexDoc, `INDEX_URL reads ${rollback.doc}, the index script writes ${indexDoc}`);
  // The retired Go client's bare name must not be what the Rust index asks for: an
  // old client auto-upgrading onto the new application identifier starts here.
  assert.doesNotMatch(rollback.doc, /^versions\.json$/, "INDEX_URL asks for the retired reference-client name");
});

test("the address the Rust client reads is the address the publish script writes by default", () => {
  // The branch, host and repository the build was compiled against must be the ones
  // `studio-update-channel.sh` commits to, or a release publishes somewhere no client
  // will ever ask about.
  assert.equal(catalog.branch, channel.branch, `CATALOG_URL reads branch ${catalog.branch}, the script writes ${channel.branch}`);
  assert.equal(rollback.branch, channel.branch, `INDEX_URL reads branch ${rollback.branch}, the script writes ${channel.branch}`);
  assert.equal(catalog.host, channel.raw_host.replace(/^[a-z]+:\/\//, ""), "CATALOG_URL is not served from the host the script advertises");
  assert.equal(catalog.repo, channel.repo, `CATALOG_URL reads ${catalog.repo}, the script writes ${channel.repo}`);
  // public_url() composes host/repo/branch/file in that order, so the root above is
  // the root the script prints — and not a shape this file assumed.
  const body = channelScript.match(/public_url\(\)\s*\{([\s\S]*?)\n\}/);
  assert.ok(body, "studio-update-channel.sh no longer defines public_url()");
  const printf = body[1].match(/printf +'([^']+)' +(.+)/);
  assert.ok(printf, "public_url() no longer builds the address with printf");
  assert.equal(
    printf[1].replace(/\\n$/, ""),
    "%s/%s/%s/%s",
    "public_url() no longer joins host, repo, branch and file",
  );
  assert.equal(
    printf[2].trim(),
    '"$raw_host" "$repo" "$branch" "$1"',
    "public_url() joins its operands in an order other than host, repo, branch, file",
  );
  // Asked of the script itself, with every override emptied so the defaults are what
  // answers: this is the strongest form of the pin, because it is the transport's own
  // output rather than this file's reading of it.
  assert.equal(publishedUrl(catalog.doc), catalog.raw, "CATALOG_URL is not the address the publish script writes");
  assert.equal(publishedUrl(rollback.doc), rollback.raw, "INDEX_URL is not the address the publish script writes");
});

test("the transport allow-list admits the host both channel documents are read from", () => {
  const decl = transportRs.match(/pub const ALLOWED_HOSTS\s*:\s*&\[&str\]\s*=\s*&?\[([\s\S]*?)\]/);
  assert.ok(decl, "ALLOWED_HOSTS is no longer a static array of string literals");
  const hosts = [...decl[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
  assert.ok(hosts.length > 0, "ALLOWED_HOSTS is empty: every update fetch would be refused");
  // The array holds one entry per dialable host, so membership is exact equality on an
  // entry: nothing here asks whether a host *contains* a name, and no entry can admit a
  // host it merely appears inside.
  const listed = (host) => hosts.some((entry) => entry === host);
  // The literal that caused the incident this file exists for.
  assert.ok(
    listed("raw.githubusercontent.com"),
    `raw.githubusercontent.com is missing from ALLOWED_HOSTS (${hosts.join(", ")}); host_rejected on every channel read`,
  );
  // Refusal happens per host, with subdomains of a listed root admitted. `admits` mirrors
  // `host_allowed()` rather than paraphrasing it, and the mirror is read against the
  // shipped body first: a JS copy of a Rust decision is only worth its assertions.
  const rule = transportRs.match(/pub fn host_allowed\(host: &str\)\s*->\s*bool\s*\{([\s\S]*?)\n\}/);
  assert.ok(rule, "host_allowed() is no longer a pub fn with a plain block body");
  const ruleBody = rule[1];
  assert.match(ruleBody, /ALLOWED_HOSTS/, "host_allowed() no longer consults the array parsed above");
  assert.match(
    ruleBody,
    /host\.trim_end_matches\(['"]\.['"]\)/,
    "host_allowed() no longer strips trailing dots, so admits() must stop stripping them too",
  );
  assert.match(
    ruleBody,
    /host\s*==\s*\*root/,
    "host_allowed() no longer compares a listed root for equality",
  );
  assert.match(
    ruleBody,
    /host\.ends_with\(&format!\(['"]\.\{root\}['"]\)\)/,
    "host_allowed() no longer requires a dot before a listed root, so subdomains now mean something else",
  );
  const admits = (host) => {
    const name = host.replace(/\.+$/, "");
    return hosts.some((root) => name === root || name.endsWith(`.${root}`));
  };
  assert.ok(admits(catalog.host), `the transport refuses CATALOG_URL's host ${catalog.host}`);
  assert.ok(admits(rollback.host), `the transport refuses INDEX_URL's host ${rollback.host}`);
  // A listed root used as a substring, not a boundary, is what `updater_tests.rs`'s
  // `host_allow_list_blocks_foreign_and_spoofed_hosts` refuses; the dotted form has no
  // Rust counterpart, so the `trim_end_matches` pin above is what licenses admitting it.
  assert.ok(admits(`${catalog.host}.`), `admits() refuses ${catalog.host} once it carries a trailing dot`);
  assert.ok(!admits("github.com.evil.com"), "admits() treats a listed root as a substring, not a boundary");
});

test("every channel writer pins CHANNEL_BRANCH to the transport's default and never names another branch", () => {
  assert.ok(channelWorkflows.length > 0, "no workflow publishes or reads the channel any more");
  // Both scripts hold a default, and a caller that forgets to export the variable gets
  // whichever one it runs; two different defaults split the channel in half.
  assert.equal(
    shellDefaults(indexScript).branch ?? shellDefaults(indexScript).channel_branch,
    channel.branch,
    "studio-versions-index.sh and studio-update-channel.sh default to different branches",
  );
  const bare = new RegExp(`(?<![-.\\w])${escape(channel.branch)}(?![-.\\w])`);
  // A YAML value may carry a trailing comment, and the env block is the one place the
  // branch is allowed to be spelled; both halves below have to agree on what that line
  // looks like or the guard fires on the pin it exists to protect.
  const pin = /^\s*(?:- )?CHANNEL_BRANCH:\s*(\S+)(?:\s+#.*)?$/;
  for (const name of channelWorkflows) {
    const body = code(workflow(name));
    const assigned = [...body.matchAll(new RegExp(pin.source, "gm"))].map((m) => m[1]);
    for (const value of assigned) {
      assert.equal(
        value,
        channel.branch,
        `${name} pins CHANNEL_BRANCH to ${value}, but the publish script writes ${channel.branch}`,
      );
    }
    // The branch may be spelled once, in the env block. Anywhere else it is a second
    // copy that a future edit can move on its own — which is how a writer ends up on a
    // branch no client reads.
    const spelled = body
      .split(/\r?\n/)
      .filter((line) => bare.test(line))
      .filter((line) => !pin.test(line));
    assert.deepEqual(spelled, [], `${name} names the channel branch outside its CHANNEL_BRANCH env block`);
    // No address built by hand: a literal URL in a workflow is the spelling that
    // survives a move of the transport's defaults, and so silently reads somewhere else.
    ban(body, /raw\.githubusercontent/, `${name} spells the raw host instead of asking studio-update-channel.sh url`);
    const absolute = [...body.matchAll(/https?:\/\/\S*\/([\w.-]+\.json)/g)].map((m) => m[0]);
    assert.deepEqual(absolute, [], `${name} hardcodes a channel document address: ${absolute.join(", ")}`);
    // An explicit ref is a branch named in a command line, and the channel is a branch.
    const refs = [...body.matchAll(/[?&]ref=([\w./-]+)|refs\/heads\/([\w./-]+)/g)]
      .map((m) => m[1] ?? m[2])
      .filter((value) => !value.includes("$"));
    for (const value of refs) {
      assert.equal(value, channel.branch, `${name} reads ref ${value}, not the channel branch ${channel.branch}`);
    }
    // The channel documents are not release assets, and never become ones again: that
    // is the whole reason the channel is a branch. Checked statement by statement — the
    // flattening that defeats quoting would otherwise let a `gh release` line and an
    // unrelated later `.json` mention read as one command.
    const releaseAssets = body
      .split(/[\n;|&(]+/)
      .map(flattened)
      .filter((line) => /ghrelease.*((latest|studio-versions|versions)\.json)/.test(line));
    assert.deepEqual(releaseAssets, [], `${name} publishes a channel document as a release asset`);
  }
});

test("the retired catalog release survives only as prose and can never be a trigger or publish target", () => {
  // Why prose is exempt: the header of studio-update-channel.sh explains that the
  // channel used to be a release named `studio-update-catalog`, and docs/UPDATE.md
  // records the move. A ban on the string itself would delete the explanation of
  // why the string must not come back. So the ban runs over executable lines only,
  // flattened so one spelling cannot hide inside quotes, a line continuation or a
  // YAML list item — the same scoping ci-automation.test.mjs gives its own bans.
  const retired = flattened("studio-update-catalog");
  const files = [
    ["scripts/studio-update-channel.sh", channelScript],
    ["scripts/studio-versions-index.sh", indexScript],
    ...channelWorkflows.map((name) => [`.github/workflows/${name}.yml`, workflow(name)]),
  ];
  for (const [name, text] of files) {
    assert.ok(
      !flattened(code(text)).includes(retired),
      `${name} still uses the retired channel release ${retired} as a trigger, tag or publish target`,
    );
  }
  // A retired-name-free regression is still a regression: the channel must not be
  // published through the release API by anything that owns it.
  ban(code(channelScript), /gh +release/, "the channel transport publishes a release again");
  ban(code(channelScript), /releases\/download/, "the channel transport reads a release asset again");
});

test("the retired versions.json probe asks the channel transport, so it cannot point at the old release", () => {
  // ci-automation.test.mjs pins the shape of this check; what is pinned here is where
  // its address comes from. All three probes are one command, so the retired document
  // is asked for at the same root the two live ones are — the root the Rust client
  // reads, proved above. Retarget the transport and the probe moves with it; retarget
  // only the probe and this test fails.
  const publish = job(workflow("release-studio-tauri"), "publish");
  const found = stepsOf(publish).find((block) => /versions\.json must 404/.test(block));
  assert.ok(found, "the Studio release no longer asserts the retired index is absent");
  // Comment lines are the owner's prose about the step; the assertions below are about
  // the commands the runner executes.
  const step = code(found);
  const asked = [...step.matchAll(/studio-update-channel\.sh +url +["']?([\w.-]+)["']?/g)].map((m) => m[1]);
  assert.deepEqual(
    asked,
    [catalog.doc, rollback.doc, "versions.json"],
    `the self-check resolves its addresses through the channel transport in an unexpected order: ${asked.join(", ")}`,
  );
  // The retired name is still the one being probed, and it is probed rather than
  // uploaded: the check expects 404 and stops the release on anything else. Only the
  // address's source and the 404 are pinned here — the retry allowance, the query string
  // and the status classification belong to the transport, and the step owning a private
  // copy of them is exactly the drift this file exists to catch.
  assert.match(step, /bash scripts\/studio-update-channel\.sh "\$@"/);
  assert.match(step, /probe retired absent "\$legacy_index"/);
  // …and it is still a gate: a non-404 stops the release, in the step that asked. The ask and the
  // stop are in different phases on purpose — the retired name is read beside the two live
  // documents so the step waits out one propagation window rather than three — so the gate is read
  // where that read's outcome is named, and both halves hold: naming it cannot be the end of the
  // story, and the step cannot finish green with an outcome marked.
  assert.match(step, /::error::versions\.json must 404/);
  const named = step.indexOf("::error::versions.json must 404");
  assert.ok(named > -1, "the retired-index check names nothing it stops for");
  assert.match(step.slice(named, named + 400), /exit 1|failed=1/, "the retired-index probe reports without stopping the release");
  assert.match(step.slice(named), /exit 1/, "an outcome marked after the retired-index probe can still end green");
  ban(step, /\bcurl\b/, "the self-check probes the retired name with a request of its own again");
  const transport = channelScript.match(/poll_public\(\)\s*\{([\s\S]*?)\n\}/);
  assert.ok(transport, "studio-update-channel.sh no longer defines poll_public()");
  assert.match(transport[1], /\[ "\$CHANNEL_LAST_STATUS" = "404" \]/, "absence is decided on something other than the status");
  assert.match(channelScript, /\|\| answer=""/, "a probe that cannot be made has no status to classify");
  ban(step, /studio-update-channel\.sh +publish +\S+ +"?versions\.json/, "the release uploads the retired index to the channel");
  // Nothing in the step reaches for the old shape, and nothing hands it a literal URL.
  ban(step, /releases\/download|raw\.githubusercontent|https?:\/\//, "the retired-index probe builds its own address");
  // …and the address the transport does produce for it is the channel root with the
  // retired name at the tail: absent there, and absent nowhere else.
  const legacy = publishedUrl("versions.json");
  assert.equal(legacy, `${catalog.root}/versions.json`, "the retired index is probed somewhere other than the channel root");
  assert.notEqual(legacy, catalog.raw);
  assert.notEqual(legacy, rollback.raw);
});

// The propagation rule, and the drift this exists to catch. `raw.githubusercontent.com`
// answers these documents with `Cache-Control: max-age=300` and no `Age`, and it keys on the
// path — the query string a probe carries is not part of the key, measured 2026-12-18 when 24
// unique `?cb=` values over 186 seconds each returned the pre-write body and the address
// flipped at 236 to 248 seconds. So the only thing that makes a read-back after a write
// reliable is an allowance at least as long as that window, and an allowance is a property of
// the transport, not of whoever calls it: the moment a caller keeps its own copy of the budget
// it can be shorter than the network without anything noticing. That is the state this
// repository shipped, and it is the state a release trips on the first overwrite of
// latest.json. Every number below is parsed out of the transport rather than retyped here.
test("the channel read-back outwaits the freshness the edge advertises", () => {
  // The measured window, pinned here rather than read back out of the transport's own prose. It
  // used to be parsed out of the warning sentence the budget is argued with, which made the guard
  // self-referential: rewriting that sentence to `60s` left this green, and a guard whose input is
  // the text it is meant to check is not a guard. The measurement lives in docs/STUDIO_RELEASE.md
  // (2026-12-18: `Cache-Control: max-age=300`, the address still serving the pre-write body for
  // 236 to 248 seconds after a write), so the doc pins below keep these numbers stale-proof.
  const maxAge = 300;
  const observedLag = 248;
  assert.ok(observedLag <= maxAge, `the measured flip at ${observedLag}s is past the ${maxAge}s freshness, so the two numbers disagree`);
  const docs = read("../docs/STUDIO_RELEASE.md");
  assert.match(docs, /max-age=300/, "docs/STUDIO_RELEASE.md no longer records the freshness this budget is priced against");
  assert.match(docs, /236 to 248 seconds/, "docs/STUDIO_RELEASE.md no longer records the measured propagation lag this budget is priced against");
  const declared = (knob) => {
    const found = channelScript.match(new RegExp(`${knob}:-(\\d+)\\}`));
    assert.ok(found, `studio-update-channel.sh no longer defaults ${knob} in one assignment`);
    return Number(found[1]);
  };
  const tries = declared("CHANNEL_VERIFY_TRIES");
  const floor = declared("CHANNEL_VERIFY_WAIT");
  const ceiling = declared("CHANNEL_VERIFY_MAX_WAIT");
  assert.ok(tries > 1, `the read-back probes ${tries} time, which is no allowance against a ${maxAge}s window`);
  assert.ok(
    ceiling >= maxAge,
    `one adaptive wait tops out at ${ceiling}s, under the ${maxAge}s the stale entry is allowed to be served for`,
  );
  assert.ok(ceiling >= floor, `the ceiling ${ceiling}s is below the floor ${floor}s, so the clamp is a lie`);
  // The loop's own shape, asked of the source rather than assumed: the ceiling is what a stale
  // answer is argued with, and it is spent at most once, so the rest of the probes are cheap.
  const loop = channelScript.match(/poll_public\(\)\s*\{([\s\S]*?)\n\}/);
  assert.ok(loop, "studio-update-channel.sh no longer defines poll_public()");
  assert.match(loop[1], /while :; do/, "the probe loop is bounded by a retry count rather than by the wall clock it allows itself");
  assert.match(loop[1], /deadline=\$\(\(\ \$\(date \+%s\) \+ verify_max_wait \)\)/, "the read carries no ceiling to run to");
  assert.match(loop[1], /\[ "\$left" -lt "\$verify_wait" \]; then break/, "nothing ends the read once the ceiling is spent");
  assert.match(loop[1], /\[ "\$gap" -gt "\$left" \] && gap="\$left"/, "one wait can outlive the ceiling the read is running on");
  assert.match(loop[1], /freshness="\$\(remaining_freshness "\$headers"\)/, "the adaptive wait is not the freshness this response advertised");
  // More than one stale answer buys a wait: an entry re-created inside the window would otherwise
  // sit outside it, which is the shape the once-per-run guard shipped with.
  assert.doesNotMatch(loop[1], /waited=1/, "the read allows itself one adaptive wait per run, so an entry re-created mid-window is never waited out");
  assert.match(loop[1], /gap="\${freshness:-\$verify_max_wait}"/, "an answer naming no freshness falls through without waiting");

  // No reader may hold its own copy of the budget, because a copy is the thing that goes stale
  // when the transport moves. `studio-update-channel.sh verify` is the read-back; a workflow
  // that defaults a CHANNEL_VERIFY_* knob has reimplemented it, weaker.
  for (const name of ["release-studio-tauri", "withdraw-studio-version"]) {
    const body = code(workflow(name));
    ban(body, /CHANNEL_VERIFY_[A-Z_]+:-\d/, `${name} defaults a propagation knob the transport also defaults`);
    ban(body, /\bsleep\b/, `${name} waits between channel probes on its own clock`);
  }
  // And the transport is the only thing that reads the public address in either workflow: the
  // guarantee is worthless if a caller can ask once, unbusted, and call that verification.
  // The class is a read of the channel, so the ban is keyed on the address the transport
  // composes, not on the word for a downloader: a channel read spelled with any other tool
  // passes a token ban, and a fetch of an unrelated pinned release archive asks it nothing.
  // A pinned archive is a different promise — it is held to declare its size and digest
  // before it is unpacked by `scripts/ci-automation.test.mjs`, which owns step structure.
  const channelHost = channel.raw_host.replace(/^[A-Za-z][A-Za-z0-9+.-]*:\/\//, "");
  assert.ok(
    /^[^/]+$/i.test(channelHost) && channelHost.includes("."),
    `studio-update-channel.sh defaults raw_host to ${channel.raw_host}, which yields no bare host to key the ban on`,
  );
  for (const name of ["release-studio-tauri", "withdraw-studio-version"]) {
    const body = code(workflow(name));
    // A fence around an empty field decides nothing, so the channel has to be addressed
    // here at all before the ban on addressing it anywhere else means anything.
    assert.match(
      flattened(body),
      /studio-update-channel\.sh/,
      `${name} never invokes the channel transport: nothing here decides how the channel is read`,
    );
    for (const [i, step] of stepsOf(body).entries()) {
      if (/studio-update-channel\.sh/.test(step)) continue;
      ban(
        flattened(step),
        new RegExp(escape(channelHost), "i"),
        `${name} step ${i + 1} names the channel host ${channelHost} outside the transport, reading the channel without its probe`,
      );
    }
  }
});

test("the channel canary runs on the CI gate", () => {
  // A sentinel that is named nowhere runs never, which is how the allow-list gap
  // stayed open: the guarantees below are worth nothing if the file is not in the
  // `node --test` list.
  const line = workflow("ci").match(/^ {6}- run: node --test.*$/m);
  assert.ok(line, ".github/workflows/ci.yml no longer runs a node --test suite at all");
  assert.ok(
    line[0].includes("scripts/studio-channel-canary.test.mjs"),
    "scripts/studio-channel-canary.test.mjs is missing from the node --test list in .github/workflows/ci.yml",
  );
});
