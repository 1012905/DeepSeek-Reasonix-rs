import assert from "node:assert/strict";
import { readdir, readFile } from "node:fs/promises";
import { test } from "node:test";
import { annotateMarkdown, markdownRefs } from "./markdown-refs.mjs";

const tag = (ref) => `<${ref}>`;

test("a reference is written at line start or after whitespace, a parenthesis or a list separator", () => {
  const source = ["#1 修复", "- 见 #2", "- 修复（#3、#4）与 (#5, #6)，#7", "- 列表(#8,#9)"].join("\n");
  assert.deepEqual(markdownRefs(source), [1, 2, 3, 4, 5, 6, 7, 8, 9]);
  assert.equal(
    annotateMarkdown(source, tag),
    ["#1<1> 修复", "- 见 #2<2>", "- 修复（#3<3>、#4<4>）与 (#5<5>, #6<6>)，#7<7>", "- 列表(#8<8>,#9<9>)"].join("\n"),
  );
});

test("colours, entities, paths, anchors and escapes are not references", () => {
  const source = [
    "- 颜色#333 与 color:#123456 与 #333abc 与 #12-a",
    "- &#10; 与 a/#11 与 \\#12 与 [段落](#13) 与 [见](https://x/#14)",
  ].join("\n");
  assert.deepEqual(markdownRefs(source), []);
  assert.equal(annotateMarkdown(source, tag), source);
});

test("a range divided by a hyphen, an en dash or an em dash names both endpoints", () => {
  const source = [
    "- 预设 (#361–#367)",
    "- 预设 #361-#367",
    "- 预设 #361—#367",
    "- 预设 #361 – #367 与（#361—#367）",
    "#361-#367 全部落地",
  ].join("\n");
  assert.deepEqual(markdownRefs(source), [361, 367, 361, 367, 361, 367, 361, 367, 361, 367, 361, 367]);
  assert.equal(
    annotateMarkdown(source, tag),
    [
      "- 预设 (#361<361>–#367<367>)",
      "- 预设 #361<361>-#367<367>",
      "- 预设 #361<361>—#367<367>",
      "- 预设 #361<361> – #367<367> 与（#361<361>—#367<367>）",
      "#361<361>-#367<367> 全部落地",
    ].join("\n"),
  );
});

test("a dash that does not join two written references invents none", () => {
  const source = [
    "- 日期 2026-12-18 与 reviewed: 2026-12-14",
    "- pages 10-20 与 rows 100 - 200",
    "- 版本 v1.0.0-alpha.7 与 studio-v1.0.0-alpha.6",
    "- Layer order stack at core/crates/serve/src/router.rs:180-201",
    "(core/crates/tools/src/builtin/readfile.rs:22-91,163-259; builtin/fileviews.rs:147-164,196-224; Go fileviews.go:65-95,141-143, readfile.go:44,140; #186 f1bd5eb77, #189 f456f2028)",
    "- 见 #361–367 与 361-#367 与 #1-#3-#5",
    "- 颜色#333-#444 与 color:#123456-#234567",
    "- 范围 #12-a 与 #333abc 与 [段落](#13-#14)",
    "- `#361`–#367 与 #361–`#367`",
  ].join("\n");
  // only the two ledger citations and the two endpoints of "#1-#3-#5" survive;
  // the last line's endpoints sit in code spans, so only the prose "#361" counts
  assert.deepEqual(markdownRefs(source), [186, 189, 361, 1, 3, 361]);
  assert.equal(
    annotateMarkdown(source, tag),
    [
      "- 日期 2026-12-18 与 reviewed: 2026-12-14",
      "- pages 10-20 与 rows 100 - 200",
      "- 版本 v1.0.0-alpha.7 与 studio-v1.0.0-alpha.6",
      "- Layer order stack at core/crates/serve/src/router.rs:180-201",
      "(core/crates/tools/src/builtin/readfile.rs:22-91,163-259; builtin/fileviews.rs:147-164,196-224; Go fileviews.go:65-95,141-143, readfile.go:44,140; #186<186> f1bd5eb77, #189<189> f456f2028)",
      "- 见 #361<361>–367 与 361-#367 与 #1<1>-#3<3>-#5",
      "- 颜色#333-#444 与 color:#123456-#234567",
      "- 范围 #12-a 与 #333abc 与 [段落](#13-#14)",
      "- `#361`–#367 与 #361<361>–`#367`",
    ].join("\n"),
  );
});

test("the prose a note actually ships with is read whole, brackets included", () => {
  const source = [
    "- UI 全面对齐：扩展市场 / 技能、工作台 / 终端 / 浏览器、设置 / 外观 / 数据、会话区（反馈卡、交付卡、停滞栏、计划折叠）、导航侧边栏、模型 / 账户 / 预设 (#361–#367)",
    "- Full UI parity pass: ext/market/skills, workbench/terminal/browser, settings/appearance/data, conversation area (run feedback, delivery card, stall bar, plan fold), nav/sidebar/session-list, model/account/preset (#361–#367)",
    "- 会话侧栏在窄屏下折叠后无法恢复的缺陷（#9507）。",
    "- **桌面窗格的提问没人接**（#9509、#9527）。",
  ].join("\n");
  assert.deepEqual(markdownRefs(source), [361, 367, 361, 367, 9507, 9509, 9527]);
});

test("alpha.6's cited range resolves to both of its endpoints", async () => {
  const source = await readFile(new URL("../release-notes/studio/1.0.0-alpha.6.md", import.meta.url), "utf8");
  assert.deepEqual([...new Set(markdownRefs(source))].sort((a, b) => a - b), [361, 365, 367, 372, 373, 374]);
});

test("code spans, fences of either kind and indented code are skipped", () => {
  const source = [
    "- `#1` 与 ``a `#2` b`` 之外 #3",
    "```",
    "#4",
    "~~~",
    "#5",
    "```",
    "#6",
    "~~~~",
    "#7",
    "```",
    "#8",
    "~~~~~",
    "#9",
    "",
    "    #10 indented code",
    "    #11 still code",
    "#12",
  ].join("\n");
  assert.deepEqual(markdownRefs(source), [3, 6, 9, 12]);
});

test("indentation inside a list item is a continuation, not code", () => {
  const source = ["- 第一项", "", "    续行提到 #1", "", "段落", "", "    #2 is code"].join("\n");
  assert.deepEqual(markdownRefs(source), [1]);
});

test("HTML comments hide references on one line or across several", () => {
  const source = ["- 可见 #1 <!-- 隐藏 #2 --> 可见 #3", "<!--", "#4", "隐藏 #5 -->", "#6 <!-- #7"].join("\n");
  assert.deepEqual(markdownRefs(source), [1, 3, 6]);
});

test("annotating leaves every other byte in place", async () => {
  const dir = new URL("../release-notes/studio/", import.meta.url);
  for (const name of (await readdir(dir, { recursive: true })).filter((entry) => entry.endsWith(".md"))) {
    const source = await readFile(new URL(name, dir), "utf8");
    assert.equal(annotateMarkdown(source, () => ""), source, name);
    assert.equal(annotateMarkdown(source, tag).replace(/<\d+>/g, ""), source, name);
  }
});
