import assert from "node:assert/strict";
import { readdir, readFile } from "node:fs/promises";
import { test } from "node:test";
import { markdownRefs } from "./markdown-refs.mjs";
import { CreditError, CreditErrorCode, defaultRepository, resolveCredits } from "./release-credits.mjs";
import { notesRefLookup, renderStudioNotes } from "./studio-release-notes.mjs";

const notes = `本版修复两件事。

## 修复

- 读图模型不再声称看不到图片（#20）(44150b0aa)
- Windows 窗口可以打开 #21
- 依赖升级 #22，并补上 #20 的回归测试
- 会话不再丢失（#23）
`;

const authors = {
  20: { kind: "pull", login: "alice", bot: false },
  21: { kind: "issue", fixes: [] },
  22: { kind: "pull", login: "dependabot[bot]", bot: true },
  23: { kind: "issue", fixes: [{ number: 30, login: "bob", bot: false }] },
};

test("pull requests credit their authors, fixed issues their fixers, the rest stay plain", async () => {
  const calls = [];
  const { credits, failures } = await resolveCredits(markdownRefs(notes), async (ref) => {
    calls.push(ref);
    return authors[ref];
  });
  assert.deepEqual(failures, []);
  assert.deepEqual(calls.sort(), [20, 21, 22, 23]);
  assert.equal(
    renderStudioNotes(notes, credits),
    `本版修复两件事。

## 修复

- 读图模型不再声称看不到图片（#20 by @alice）(44150b0aa)
- Windows 窗口可以打开 #21
- 依赖升级 #22，并补上 #20 by @alice 的回归测试
- 会话不再丢失（#23 fixed in #30 by @bob）

## 贡献者

感谢本版本的贡献者：@alice、@bob
`,
  );
});

test("an unresolved ref stays plain and is reported by code", async () => {
  const { credits, failures } = await resolveCredits(markdownRefs(notes), async (ref) => {
    if (ref === 20) throw new CreditError(CreditErrorCode.unreachable, "#20: down", { ref });
    return authors[ref];
  });
  assert.deepEqual(failures.map((failure) => [failure.ref, failure.code]), [[20, CreditErrorCode.unreachable]]);
  const rendered = renderStudioNotes(notes, credits);
  assert.doesNotMatch(rendered, /#20 by/);
  assert.match(rendered, /#23 fixed in #30 by @bob/);
  assert.match(rendered, /感谢本版本的贡献者：@bob\n$/);
});

test("committed notes render unchanged when nothing is credited", async () => {
  const dir = new URL("../release-notes/studio/", import.meta.url);
  for (const name of (await readdir(dir, { recursive: true })).filter((entry) => entry.endsWith(".md"))) {
    const source = await readFile(new URL(name, dir), "utf8");
    assert.equal(renderStudioNotes(source, new Map()), `${source.trimEnd()}\n`, name);
  }
});

test("a number naming a discussion or nothing stays plain and only warns", async () => {
  const source = "- 讨论见 #40，颜色改为 #123456\n";
  const { credits, failures, warnings } = await resolveCredits(markdownRefs(source), async (ref) =>
    ref === 40 ? { kind: "discussion" } : { kind: "missing" },
  );
  assert.deepEqual(failures, []);
  assert.deepEqual(
    warnings.map((warning) => warning.code),
    [CreditErrorCode.discussion, CreditErrorCode.notFound],
  );
  assert.equal(renderStudioNotes(source, credits), source);
});

test("an item whose only author is excluded renders plain and lists no contributor", () => {
  const credits = new Map([
    [1, { kind: "pull", login: "owner", bot: true }],
    [2, { kind: "issue", fixes: [{ number: 9, login: "owner", bot: true }] }],
  ]);
  assert.equal(renderStudioNotes("摘要。\n\n## 修复\n\n- 一 #1\n- 二 #2\n", credits), "摘要。\n\n## 修复\n\n- 一 #1\n- 二 #2 fixed in #9\n");
});

test("notes with an English part credit contributors in each language and keep the marker between them", async () => {
  const both = `本版修复一件事。

## 修复

- 会话不再丢失（#20）

---

<!-- lang:en -->

This release fixes one thing.

## Fixed

- Sessions are no longer lost (#20)
`;
  const { credits } = await resolveCredits(markdownRefs(both), async (ref) => authors[ref]);
  const rendered = renderStudioNotes(both, credits);
  const [first, english] = rendered.split("<!-- lang:en -->");
  assert.match(first, /会话不再丢失（#20 by @alice）/);
  assert.match(first, /## 贡献者\n\n感谢本版本的贡献者：@alice\n\n---\n\n$/);
  assert.match(english, /Sessions are no longer lost \(#20 by @alice\)/);
  assert.match(english, /## Contributors\n\nThanks to this release's contributors: @alice\n$/);
  assert.equal(rendered.split("## 贡献者").length, 2);
});

// Records the GraphQL variables each ref is asked with; every ref is a pull
// request by the named login.
function fakeReleaseGitHub(authors) {
  const queries = [];
  const fetchImpl = async (_url, init) => {
    const { variables } = JSON.parse(init.body);
    queries.push(variables);
    const login = authors[variables.number];
    const node = login ? { __typename: "PullRequest", author: { login, __typename: "User" } } : null;
    return {
      ok: true,
      status: 200,
      headers: { get: () => null },
      json: async () => ({ data: { repository: { discussion: null, issueOrPullRequest: node } } }),
    };
  };
  return { queries, fetchImpl };
}

const twoRefs = "摘要。\n\n## 修复\n\n- 窗口可以打开 #373\n- 依赖已升级 #374\n";

test("a citation of the repository being released credits its author and not its owner", async () => {
  const { queries, fetchImpl } = fakeReleaseGitHub({ 373: "grace", 374: "octo" });
  const lookup = notesRefLookup({ GITHUB_REPOSITORY: "octo/space", GH_TOKEN: "t" }, { fetchImpl });
  const { credits, failures, warnings } = await resolveCredits(markdownRefs(twoRefs), lookup);
  assert.deepEqual(failures, []);
  assert.deepEqual(warnings, []);
  assert.deepEqual(
    queries.map((q) => `${q.owner}/${q.name}#${q.number}`).sort(),
    ["octo/space#373", "octo/space#374"],
  );
  const rendered = renderStudioNotes(twoRefs, credits);
  assert.match(rendered, /#373 by @grace/);
  assert.doesNotMatch(rendered, /#374 by/);
  assert.match(rendered, /## 贡献者\n\n感谢本版本的贡献者：@grace\n$/);
});

test("without GITHUB_REPOSITORY the retired default is still queried, owner exclusion included", async () => {
  const { queries, fetchImpl } = fakeReleaseGitHub({ 373: "grace", 374: "octo" });
  const lookup = notesRefLookup({ GH_TOKEN: "t" }, { fetchImpl });
  const { credits } = await resolveCredits(markdownRefs(twoRefs), lookup);
  const [owner, name] = defaultRepository.split("/");
  assert.deepEqual(
    queries.map((q) => `${q.owner}/${q.name}#${q.number}`).sort(),
    [`${owner}/${name}#373`, `${owner}/${name}#374`],
  );
  // Neither author is that repository's owner, so a local preview credits both.
  assert.match(renderStudioNotes(twoRefs, credits), /#374 by @octo/);
});
