// What this file proves: every refusal code the desktop client branches on is one the
// Rust kernel emits, spelled identically.
//
// The two sides are joined by nothing the compiler can see — a Rust string constant
// here, a hard-coded literal inside `code === "…"` there — and neither xtask's refusal-
// envelope pair nor `wire.parity.test.ts`'s SSE kinds compares the code vocabulary.
import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const rel = (p) => path.relative(root, p).replace(/\\/g, "/");

// A refusal code: a lowercase dotted identifier, the kernel's wire-stable shape.
const CODE = "[a-z][a-z0-9_]*(?:\\.[a-z0-9_]+)+";

function walk(dir, out = []) {
  for (const entry of readdirSync(dir)) {
    if (entry === "node_modules" || entry === "target" || entry === "dist") continue;
    const p = path.join(dir, entry);
    if (statSync(p).isDirectory()) walk(p, out);
    else out.push(p);
  }
  return out;
}
const lineOf = (src, index) => src.slice(0, index).split("\n").length;
// Whether an expression names the code field, in any of its client spellings:
// `code`, `p.code`, `e.reason?.code`.
const isCodeExpr = (expr) => /(^|\.)code$/.test((expr || "").trim());

// A doc comment is not a producer, but the kernel's quote codes verbatim —
// `themes.rs`'s `/// Go saveFailed(422, "theme.unreadable", …)` — so leaving prose in
// would keep a renamed constant green. Newlines survive so reported lines stay true.
function stripComments(src) {
  let out = "";
  let inString = false;
  let inBlock = false;
  for (let i = 0; i < src.length; i++) {
    const c = src[i];
    const two = src.slice(i, i + 2);
    if (inBlock) {
      if (two === "*/") {
        inBlock = false;
        i++;
        out += "  ";
      } else out += c === "\n" ? "\n" : " ";
      continue;
    }
    if (inString) {
      out += c;
      if (c === "\\") {
        out += src[++i] ?? "";
      } else if (c === '"') inString = false;
      continue;
    }
    if (two === "/*") {
      inBlock = true;
      i++;
      out += "  ";
      continue;
    }
    if (two === "//") {
      while (i < src.length && src[i] !== "\n") i++;
      out += "\n";
      continue;
    }
    if (c === '"') inString = true;
    out += c;
  }
  return out;
}

// The Rust sources that carry refusal identities: every crate's own code, not its
// integration tests, which may quote a code without emitting it.
const kernelSources = () =>
  walk(path.join(root, "Core/crates"))
    .filter((f) => f.endsWith(".rs"))
    .filter((f) => /[/\\]src[/\\]/.test(f))
    .filter((f) => !/[/\\]tests[/\\]|_tests?\.rs$/.test(f));

// A `{`-balanced body starting just after a header match, so `code()` methods that
// span lines are read whole rather than by line count.
function bodyOf(src, fromBrace) {
  let depth = 0;
  for (let i = fromBrace; i < src.length; i++) {
    if (src[i] === "{") depth++;
    else if (src[i] === "}") {
      depth--;
      if (depth === 0) return src.slice(fromBrace + 1, i);
    }
  }
  return "";
}

// The kernel hands an identity to the wire in three shapes, each located by grep: a
// named `const` (`refuse.rs`), a returned match arm (`updater/transport.rs`'s `code()`),
// and a bare argument line — how `record_failed(…, "update.disk", …)` and an inline
// `Reason::new` both read. Parsing constants alone reports ported codes as drift.
// A trailing file extension, `manifest.json` and friends, is a path not an identity.
const NOT_A_CODE = /\.(?:json|toml|ya?ml|md|rs|txt|lock|sh|ps1|html|css|js|ts|exe|py|go|csv|log|pid|ini|cfg|bin|dat|db|sqlite|png|svg|ico|cjs|mjs)$/;

function kernelCodes() {
  const found = new Map();
  const record = (code, where) => {
    if (NOT_A_CODE.test(code)) return;
    if (!found.has(code)) found.set(code, []);
    found.get(code).push(where);
  };
  const rules = [
    new RegExp(`^\\s*(?:pub\\s+)?const\\s+[A-Z0-9_]+\\s*:\\s*&str\\s*=\\s*"(${CODE})"`, "gm"),
    new RegExp(`=>\\s*"(${CODE})"`, "g"),
    new RegExp(`^\\s*"(${CODE})",?$`, "gm"),
  ];
  for (const file of kernelSources()) {
    const src = stripComments(readFileSync(file, "utf8"));
    const at = (index) => `${rel(file)}:${lineOf(src, index)}`;
    for (const re of rules) {
      re.lastIndex = 0;
      let m;
      while ((m = re.exec(src))) record(m[1], at(m.index));
    }
  }
  return found;
}

const clientSources = () =>
  walk(path.join(root, "GUI/desktop-tauri/src"))
    .filter((f) => /\.(ts|vue)$/.test(f))
    .filter((f) => !/\.test\.|\.spec\.[jt]sx?$/.test(f));

// Client side: the literals a caller actually routes on. The i18n `SAID` table is
// deliberately not here — it renders a code, it does not branch on one, and Direction B
// counts it so a rendered-but-unbranched code is not reported as having no story.
function clientCodes() {
  const branch = new Map();
  const rendered = new Set();
  const record = (code, where) => {
    if (!branch.has(code)) branch.set(code, []);
    branch.get(code).push(where);
  };
  const cmp = [
    // `e.reason?.code === "x.y"`
    new RegExp(`([\\w$.?]{1,40})\\s*(?:===|!==|==|!=)\\s*"(${CODE})"`, "g"),
    // `"x.y" === code`
    new RegExp(`"(${CODE})"\\s*(?:===|!==|==|!=)\\s*([\\w$.?]{1,40})`, "g"),
  ];
  const switchRe = /switch\s*\(([^)]{0,60})\)\s*\{/g;
  const listRe = new RegExp(`\\[((?:\\s*"${CODE}"\\s*,)+\\s*"${CODE}"\\s*)\\]\\.includes\\(\\s*([\\w$.?]{1,40})\\s*\\)`, "g");
  const declRe = new RegExp(`export\\s+const\\s+([A-Z][A-Z0-9_]{2,})\\s*(?::[^=\\n]+)?=\\s*(\\[[^\\]]*\\]|"${CODE}")`, "g");
  for (const file of clientSources()) {
    const src = stripComments(readFileSync(file, "utf8"));
    const at = (index) => `${rel(file)}:${lineOf(src, index)}`;
    for (const re of cmp) {
      re.lastIndex = 0;
      let m;
      while ((m = re.exec(src))) {
        const leading = re === cmp[0];
        const expr = leading ? m[1] : m[2];
        const code = leading ? m[2] : m[1];
        if (isCodeExpr(expr)) record(code, `${at(m.index)} (on ${expr.trim()})`);
      }
    }
    switchRe.lastIndex = 0;
    let m;
    while ((m = switchRe.exec(src))) {
      if (!isCodeExpr(m[1])) continue;
      const body = bodyOf(src, switchRe.lastIndex - 1);
      const caseRe = new RegExp(`case\\s*"(${CODE})"`, "g");
      let c;
      while ((c = caseRe.exec(body))) record(c[1], `${at(switchRe.lastIndex + c.index)} (switch on ${m[1].trim()})`);
    }
    listRe.lastIndex = 0;
    while ((m = listRe.exec(src))) {
      if (!isCodeExpr(m[2])) continue;
      for (const c of m[1].matchAll(new RegExp(`"(${CODE})"`, "g"))) record(c[1], `${at(m.index)} (list on ${m[2].trim()})`);
    }
    // `DEVICE_UNPAIRED = "device.unauthorized"` … `code === DEVICE_UNPAIRED`: the literal
    // is one hop from the comparison, and http_error.ts writes it that way.
    declRe.lastIndex = 0;
    while ((m = declRe.exec(src))) {
      const codes = [...m[2].matchAll(new RegExp(`"(${CODE})"`, "g"))].map((c) => c[1]);
      if (!codes.length) continue;
      const uses = new RegExp(`(?:${m[1]}\\s*(?:===|!==|==|!=|\\.includes\\()|(?:===|!==|==|!=)\\s*${m[1]})`, "g");
      let u;
      let routed = false;
      while ((u = uses.exec(src))) {
        const window = src.slice(Math.max(0, u.index - 60), u.index + 60);
        if (/[\w$.?]code\b/.test(window)) {
          routed = true;
          break;
        }
      }
      if (routed) for (const c of codes) record(c, `${at(m.index)} (named ${m[1]})`);
    }
    if (rel(file).endsWith("src/i18n/kernel.ts")) {
      const said = new RegExp(`^\\s{2}"(${CODE})"\\s*:`, "gm");
      let s;
      while ((s = said.exec(src))) rendered.add(s[1]);
    }
  }
  return { branch, rendered };
}

// Client codes still answering with the Go host's identity: each is present in the
// shipped `TUI/reasonix-studio-host.exe` and absent from every Rust source. Recorded the
// way `wireparity_table.rs` records `PENDING` rows — an exclusion the gate can see, not
// one it drops — and re-checked below, so this list cannot absorb a new wrong literal.
const PORT_PENDING = [
  "browser.open_failed",
  "history.pagination_unsupported",
  "market.filter_unsupported",
  "provider.saved_model_unlisted",
  "provider.saved_while_running",
  "runtime.rebuild_failed",
  "update.delta.disk",
  "update.delta.fetch_failed",
  "update.delta.mismatch",
  "update.delta.not_swappable",
  "update.delta.timed_out",
  "update.delta.too_large",
  "update.download_stalled",
  "update.not_applied",
];

test("every refusal code the desktop client branches on is emitted by the kernel", () => {
  const kernel = kernelCodes();
  const { branch } = clientCodes();
  assert.ok(kernel.size > 300, `kernel parse looks broken: only ${kernel.size} codes found`);
  assert.ok(branch.size > 25, `client parse looks broken: only ${branch.size} codes found`);

  const drift = [];
  for (const [code, used] of branch) {
    if (kernel.has(code) || PORT_PENDING.includes(code)) continue;
    // Say which kernel namespace the client reached for, so the fix is obvious:
    // a sibling spelling in the same namespace is the usual cause.
    const ns = code.split(".")[0];
    const siblings = [...kernel.keys()].filter((k) => k.startsWith(`${ns}.`));
    drift.push(`client branches on "${code}" at\n    ${used.join("\n    ")}\n    but no Rust source emits it${siblings.length ? `; the kernel's "${ns}.*" set is: ${siblings.sort().join(", ")}` : ""}`);
  }
  assert.deepEqual(drift, [], `refusal-code drift (client literal with no kernel producer):\n\n${drift.join("\n\n")}\n`);
});

test("PORT_PENDING only covers codes the kernel has not ported yet", () => {
  const kernel = kernelCodes();
  const { branch } = clientCodes();
  const landed = PORT_PENDING.filter((code) => kernel.has(code));
  assert.deepEqual(
    landed,
    [],
    `these client codes now have a Rust producer and must leave PORT_PENDING:\n${landed.map((c) => `  ${c} -> ${kernel.get(c)[0]}`).join("\n")}`,
  );
  const unused = PORT_PENDING.filter((code) => !branch.has(code));
  assert.deepEqual(
    unused,
    [],
    `nothing in the client branches on these, so PORT_PENDING is carrying dead weight:\n${unused.map((c) => `  ${c}`).join("\n")}`,
  );
});

// The declared table is the kernel's whole refusal vocabulary: a code the shell can
// answer with and Studio has no sentence for reaches a reader as the kernel's English.
// Nothing asserted that intersection before — the read below was report-only.
const REFUSE_TABLE = "Core/crates/serve/src/refuse.rs";

function declaredCodes() {
  const src = stripComments(readFileSync(path.join(root, REFUSE_TABLE), "utf8"));
  const found = new Set();
  for (const m of src.matchAll(new RegExp(`"(${CODE})"`, "g"))) {
    if (!NOT_A_CODE.test(m[1])) found.add(m[1]);
  }
  return found;
}

// Recorded debt, not a ceiling: a code leaves this list when Studio gains its wording.
// An empty list means every declared refusal has a sentence, and a new refusal added
// to the table without one is red on the pull request that adds it.
const STUDIO_MISSING = [];

test("every refusal code the kernel declares has Studio wording", () => {
  const declared = declaredCodes();
  const { rendered } = clientCodes();
  assert.ok(declared.size > 250, `refuse.rs parse looks broken: only ${declared.size} codes found`);
  // A key that gained its wording must leave the list, so the exception cannot sit
  // there after the work is done and hide the next gap in the same namespace.
  const retired = STUDIO_MISSING.filter((code) => rendered.has(code));
  assert.deepEqual(
    retired,
    [],
    `these codes now have Studio wording and must leave STUDIO_MISSING:\n${retired.map((c) => `  ${c}`).join("\n")}`,
  );
  const missing = [...declared].filter((code) => !rendered.has(code) && !STUDIO_MISSING.includes(code)).sort();
  assert.deepEqual(
    missing,
    [],
    `${missing.length} declared refusal codes have no key in GUI/desktop-tauri/src/i18n/kernel.ts:\n${missing.map((c) => `  ${c}`).join("\n")}`,
  );
});

// The reverse read: a Studio key no Rust source emits is wording nothing can reach.
// The committed baseline is the Go shell's vocabulary the Rust kernel has not ported
// yet; it only shrinks, so a key written for a code nobody sends fails today.
const STUDIO_ORPHAN_BASELINE = JSON.parse(
  readFileSync(path.join(root, "scripts/refusal-studio-keys-baseline.json"), "utf8"),
);

test("every Studio refusal key names a code some kernel source emits", () => {
  const kernel = kernelCodes();
  const { rendered } = clientCodes();
  const baseline = new Set(STUDIO_ORPHAN_BASELINE);
  assert.ok(baseline.size > 300, `baseline parse looks broken: only ${baseline.size} codes`);
  const fresh = [...rendered].filter((code) => !kernel.has(code) && !baseline.has(code)).sort();
  assert.deepEqual(
    fresh,
    [],
    `${fresh.length} Studio keys name no code any kernel source emits:\n${fresh.map((c) => `  ${c}`).join("\n")}`,
  );
  const landed = STUDIO_ORPHAN_BASELINE.filter((code) => kernel.has(code)).sort();
  assert.deepEqual(
    landed,
    [],
    `these baseline orphans now have a Rust producer and must leave the baseline:\n${landed.map((c) => `  ${c} -> ${kernel.get(c)[0]}`).join("\n")}`,
  );
});

// An inventory, not a gate: the kernel already refuses with codes no UI case has
// claimed yet — #473 adds `CODE_WITHDRAWAL_UNCONFIRMED = "update.withdrawal_unconfirmed"`
// with no `versionFailure.ts` branch beside it. Asserting here would block that lane;
// it becomes an assertion once a code with no client story is genuinely a defect.
test("kernel codes with no client-facing story (report only)", () => {
  const kernel = kernelCodes();
  const { branch, rendered } = clientCodes();
  const orphan = [...kernel.keys()]
    .filter((code) => !branch.has(code) && !rendered.has(code))
    .sort();
  const grouped = new Map();
  for (const code of orphan) {
    const ns = code.split(".")[0];
    if (!grouped.has(ns)) grouped.set(ns, []);
    grouped.get(ns).push(code);
  }
  console.log(
    `\nrefusal-code inventory: ${kernel.size} kernel codes, ${branch.size} client branches, ` +
      `${rendered.size} rendered in i18n/kernel.ts, ${orphan.length} with neither.\n` +
      `unseen by the desktop client, by namespace:\n` +
      [...grouped.entries()]
        .sort((a, b) => b[1].length - a[1].length)
        .map(([ns, codes]) => `  ${ns} (${codes.length}): ${codes.join(" ")}`)
        .join("\n"),
  );
});
