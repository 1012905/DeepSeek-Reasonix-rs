// @vitest-environment jsdom
//
// What this file proves: a conversation row's trash asks before it deletes. The
// kept rows under it already do (KeptRows), the bulk strip already does, and the
// single row was the one place a hover icon ended a conversation on a press.
import { afterEach, describe, expect, it, vi } from "vitest";
import { mount, type VueWrapper } from "@vue/test-utils";
import { nextTick } from "vue";
import "../testkit";
import Sidebar from "../Sidebar.vue";
import { MockHub } from "../../port/mock_hub";
import type { HubPort, TreeWorkspace } from "../../port/hub";
import { boot, STORAGE, t } from "../../i18n";

const TREE: TreeWorkspace[] = [
  {
    root: "/work/site",
    name: "site",
    remembered: true,
    sessions: [
      { path: "/work/site/a.jsonl", name: "a", title: "重构登录页", turns: 3 },
      { path: "/work/site/b.jsonl", name: "b", title: "修复构建脚本", turns: 1 },
    ],
  },
];

const ROW = '/work/site/a.jsonl';
const opened: VueWrapper[] = [];

afterEach(() => {
  while (opened.length > 0) opened.pop()?.unmount();
  localStorage.removeItem(STORAGE);
  localStorage.removeItem("rx-sidebar-folds");
  document.body.querySelectorAll(".session-pop, .pickveil").forEach((el) => el.remove());
  vi.restoreAllMocks();
  boot();
});

const rail = (props: Record<string, unknown> = {}) => {
  const hub = new MockHub() as unknown as HubPort;
  const wrapper = mount(Sidebar, {
    props: {
      hub,
      tree: TREE,
      active: "",
      busy: false,
      onOpenSession: () => {},
      onNewSession: () => {},
      onAddWorkspace: () => {},
      onArchiveWorkspace: () => {},
      reload: async () => {},
      onError: () => {},
      onRenameSession: () => {},
      onArchiveSession: () => {},
      onDeleteSession: () => {},
      ...props,
    },
    attachTo: document.body,
  });
  opened.push(wrapper);
  return { wrapper, hub };
};

const settle = async (times = 6) => { for (let i = 0; i < times; i++) { await Promise.resolve(); await nextTick(); } };

const trash = (wrapper: VueWrapper) =>
  wrapper.get(`.sessrow[data-target="${ROW}"] [data-action="session.delete"]`);

describe("deleting one conversation", () => {
  it("asks on the first press and deletes only on the answer", async () => {
    boot();
    const onDeleteSession = vi.fn();
    const { wrapper } = rail({ onDeleteSession });
    await settle();

    await trash(wrapper).trigger("click");
    await settle();

    expect(onDeleteSession, "the first press only asks").not.toHaveBeenCalled();
    const ask = wrapper.get('[role="alertdialog"]');
    expect(ask.text()).toContain(t("session.delete_this_session"));
    expect(ask.text()).toContain(t("common.deletes_it_together_with_its"));
    // The row it replaced held the keyboard, so the question takes it.
    expect(document.activeElement).toBe(ask.get('[data-action="layer.dismiss"]').element);

    await ask.get('[data-action="session.delete"][data-danger]').trigger("click");
    await settle();

    expect(onDeleteSession).toHaveBeenCalledExactlyOnceWith(ROW);
    expect(wrapper.find('[role="alertdialog"]').exists()).toBe(false);
  });

  it("leaves the conversation alone when the ask is cancelled", async () => {
    boot();
    const onDeleteSession = vi.fn();
    const { wrapper } = rail({ onDeleteSession });
    await settle();

    await trash(wrapper).trigger("click");
    await settle();
    await wrapper.get('[role="alertdialog"] [data-action="layer.dismiss"]').trigger("click");
    await settle();

    expect(onDeleteSession).not.toHaveBeenCalled();
    expect(wrapper.find('[role="alertdialog"]').exists()).toBe(false);
    expect(wrapper.find(`.sessrow[data-target="${ROW}"]`).exists()).toBe(true);
  });

  it("puts the row back when Escape answers the ask", async () => {
    boot();
    const onDeleteSession = vi.fn();
    const { wrapper } = rail({ onDeleteSession });
    await settle();

    await trash(wrapper).trigger("click");
    await settle();
    await wrapper.get('[role="alertdialog"]').trigger("keydown", { key: "Escape" });
    await settle();

    expect(onDeleteSession, "Escape is not a yes").not.toHaveBeenCalled();
    expect(wrapper.find(`.sessrow[data-target="${ROW}"]`).exists()).toBe(true);
  });

  it("keeps the other rows out of the question", async () => {
    boot();
    const onDeleteSession = vi.fn();
    const { wrapper } = rail({ onDeleteSession });
    await settle();

    await trash(wrapper).trigger("click");
    await settle();

    expect(wrapper.findAll('[role="alertdialog"]')).toHaveLength(1);
    expect(wrapper.find('.sessrow[data-target="/work/site/b.jsonl"]').exists()).toBe(true);
    expect(wrapper.text()).toContain("修复构建脚本");
  });
});
