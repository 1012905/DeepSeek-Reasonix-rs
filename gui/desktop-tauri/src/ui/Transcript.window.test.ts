// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { nextTick, ref } from "vue";
import { cleanup, render, waitFor } from "@testing-library/vue";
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

// jsdom has no scrolling box: writing scrollTop stores the number you handed it,
// so a component can never learn its estimate overshot. A browser clamps to the
// height the content really has, and the bounded landing leans on that clamp.
function clampedScroller(root: HTMLElement, viewport: number, height: () => number) {
  let at = 0;
  Object.defineProperty(root, "clientHeight", { get: () => viewport, configurable: true });
  Object.defineProperty(root, "scrollHeight", { get: () => height(), configurable: true });
  Object.defineProperty(root, "scrollTop", {
    get: () => at,
    set: (value: number) => {
      at = Math.max(0, Math.min(value, Math.max(0, height() - viewport)));
    },
    configurable: true,
  });
}

const landedOn = () => (Element.prototype.scrollIntoView as ReturnType<typeof vi.fn>).mock.instances;

it("lands a deep jump by scrolling its host group into range", async () => {
  Element.prototype.scrollIntoView = vi.fn();
  const items = Array.from({ length: COUNT }, (_, i) => user(i));
  const { container } = render(Transcript, { props: { ...base(items), focus: { item: "u3000", n: 1 } } as never });
  await waitFor(() => expect(landedOn()).toHaveLength(1));
  expect(landedOn()[0]).toBe(container.querySelector('[data-item="u3000"]'));
  expect(chunks(container).length).toBeLessThanOrEqual(maxMountedGroups(COUNT));
  vi.restoreAllMocks();
});

it("gives the view back when a jump cannot reach its group, and retries on the next revision", async () => {
  Element.prototype.scrollIntoView = vi.fn();
  const items = Array.from({ length: COUNT }, (_, i) => user(i));
  const props = { ...base(items), focus: { item: "u3000", n: 1 }, hidden: true, revision: 0 };
  const { container, rerender } = render(Transcript, { props: props as never });
  const root = rootOf(container);
  let measured = 1200;
  clampedScroller(root, VIEWPORT, () => measured);

  await rerender({ ...props, hidden: false, revision: 1 } as never);
  // Each landing pass waits on one tick, so a macrotask drains the whole
  // two-pass attempt: what follows is its settled outcome, not a frame of it.
  await new Promise((done) => setTimeout(done, 0));
  expect(landedOn()).toHaveLength(0);
  expect(container.querySelector('[data-item="u4999"]')).not.toBeNull();
  expect(container.querySelector('[data-item="u3000"]')).toBeNull();

  measured = COUNT * ROW;
  await rerender({ ...props, hidden: false, revision: 2 } as never);
  await waitFor(() => expect(landedOn()).toHaveLength(1));
  expect(landedOn()[0]).toBe(container.querySelector('[data-item="u3000"]'));
  vi.restoreAllMocks();
});
