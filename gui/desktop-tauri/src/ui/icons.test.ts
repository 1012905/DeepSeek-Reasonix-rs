// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { STORAGE, boot } from "../i18n";
import { categoryOf, runLabelFor } from "./icons";

// One tool per RUNNING category. The row a user reads while a call runs is
// picked by category, not by tool name, so a name per bucket is the whole surface.
const BY_CATEGORY: Record<string, string> = {
  plan: "submit_plan", read: "read_file", net: "web_search", deleg: "task",
  bash: "bash", write: "edit_file", mem: "remember", mcp: "use_capability",
};

afterEach(() => {
  localStorage.setItem(STORAGE, "zh");
  boot();
});

describe("the running-tool row", () => {
  it("covers every category the label table is keyed by", () => {
    for (const [category, tool] of Object.entries(BY_CATEGORY)) expect(categoryOf(tool), tool).toBe(category);
  });

  it("answers an English window in English", () => {
    localStorage.setItem(STORAGE, "en");
    boot();
    const leaked = Object.entries(BY_CATEGORY)
      .map(([category, tool]) => [category, runLabelFor(tool)] as const)
      .filter(([, label]) => /[一-鿿]/.test(label))
      .map(([category, label]) => `${category}: ${label}`);
    expect(leaked, "Chinese left the English catalogue and reached the tool row").toEqual([]);
  });

  it("says what each kind of call is doing, in English", () => {
    localStorage.setItem(STORAGE, "en");
    boot();
    expect(Object.fromEntries(Object.values(BY_CATEGORY).map((tool) => [tool, runLabelFor(tool)]))).toEqual({
      submit_plan: "Planning…", read_file: "Loading…", web_search: "On the web…", task: "Delegating…",
      bash: "Running…", edit_file: "Editing…", remember: "Writing to memory…", use_capability: "Calling MCP…",
    });
  });

  it("keeps the Chinese wording it had before", () => {
    localStorage.setItem(STORAGE, "zh");
    boot();
    expect(Object.fromEntries(Object.values(BY_CATEGORY).map((tool) => [tool, runLabelFor(tool)]))).toEqual({
      submit_plan: "正在写计划…", read_file: "正在读取…", web_search: "正在联网…", task: "正在派活…",
      bash: "正在执行…", edit_file: "正在改写…", remember: "正在写入记忆…", use_capability: "正在调 MCP…",
    });
  });
});
