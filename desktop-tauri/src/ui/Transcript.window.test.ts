// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it } from "vitest";
import { nextTick, ref } from "vue";
import { cleanup, render } from "@testing-library/vue";
import "./testkit";
import { boot } from "../i18n";
import type { Item } from "../state/session";
import Transcript from "./Transcript.vue";
import { maxMountedGroups } from "./virtual_window";

beforeEach(() => boot());
afterEach(cleanup);

const COUNT = 5000;
const ROW = 120;
const VIEWPORT = 800;
const user = (i: number): Item => ({ t: "user", id: `u${i}`, text: `message ${i}`, pending: false, at: 0 });

const base = (items: Item[]) => ({
  items,
  revision: 0,
  waiting: {},
  scroll: ref<HTMLDivElement | null>(null),
  hidden: false,
  focus: null,
  onApprove: async () => {},
  onFullAccess: async () => {},
  onPlan: async () => {},
  onAnswer: async () => {},
  onForget: () => {},
  onExtInvoke: () => {},
  onExtSubmit: () => {},
  needsProject: false,
  onOpenProject: () => {},
  onKeepHere: () => {},
  checkpoints: new Map(),
  onPrepareRewind: async () => {},
  onPrepareFileRevert: async () => {},
  onCommitFileRevert: async () => {},
  onCommitRewind: async () => {},
  entering: [],
  onEntered: () => {},
});

const rootOf = (container: Element) => container.querySelector(".scroll") as HTMLElement;
const chunks = (container: Element) => container.querySelectorAll(".chunk");

// jsdom has no layout: stub the geometry the scroll handler reads so a scroll
// to the top/middle/bottom drives the same pinned decisions a real browser does.
function placeAt(root: HTMLElement, top: number) {
  Object.defineProperty(root, "scrollHeight", { value: COUNT * ROW, configurable: true });
  Object.defineProperty(root, "clientHeight", { value: VIEWPORT, configurable: true });
  root.scrollTop = top;
  root.dispatchEvent(new Event("scroll"));
}

it("keeps the mounted chunk count bounded for a 5000-message transcript", async () => {
  const items = Array.from({ length: COUNT }, (_, i) => user(i));
  const { container } = render(Transcript, { props: base(items) as never });
  await nextTick();
  placeAt(rootOf(container), 0);
  await nextTick();
  expect(chunks(container).length).toBeLessThanOrEqual(maxMountedGroups(COUNT));
  expect(container.querySelector('[data-item="u0"]')).not.toBeNull();
});

it("mounts the tail when scrolled to the bottom", async () => {
  const items = Array.from({ length: COUNT }, (_, i) => user(i));
  const { container } = render(Transcript, { props: base(items) as never });
  await nextTick();
  placeAt(rootOf(container), COUNT * ROW);
  await nextTick();
  expect(container.querySelector(`[data-item="u${COUNT - 1}"]`)).not.toBeNull();
  expect(chunks(container).length).toBeLessThanOrEqual(maxMountedGroups(COUNT));
});

it("mounts the row under a middle scroll position", async () => {
  const items = Array.from({ length: COUNT }, (_, i) => user(i));
  const { container } = render(Transcript, { props: base(items) as never });
  await nextTick();
  placeAt(rootOf(container), 2500 * ROW);
  await nextTick();
  expect(container.querySelector('[data-item="u2500"]')).not.toBeNull();
  expect(chunks(container).length).toBeLessThanOrEqual(maxMountedGroups(COUNT));
});
