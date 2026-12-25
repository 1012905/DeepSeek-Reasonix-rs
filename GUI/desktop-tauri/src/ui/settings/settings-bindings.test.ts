// @vitest-environment jsdom
// Every settings control is asked to do the one job it has: what a person types, picks or
// presses has to land somewhere the component can see.
//
// The bug this guards is a shape, not a typo. A handler written curried —
// `const text = (key) => (e) => patch(…)` — and bound as `@input="text('server')"` typechecks
// and renders. An inline template expression runs as a STATEMENT, so Vue called the outer
// function, got the inner one back and threw it away: the draft never moved, and the box kept
// showing what was typed into the DOM rather than what the component holds. `vue-tsc` cannot
// see it, because a function-returning function is assignable to a handler declared void. Four
// panels shipped that way.
//
// Three readings come out of driving a control, and only two are asserted.
//
//   DISCARDED — the live handler ran and handed back a function while nothing was written.
//   That combination is this bug and nothing else, so it is asserted everywhere and never
//   exempted. A handler that legitimately returns a function (a subscription, a promise-like)
//   also wrote something, and is not claimed.
//
//   SILENT — a handler the template attached that the event never reached. Asserted: a binding
//   that cannot fire is a control that does not exist.
//
//   INERT — nothing was written: not the rendered value, not the component's state, not a port
//   call, not a callback, not an emit, not a mutation of the page. Reported, never asserted,
//   because a probe cannot tell a dead control from an honest one: clicking "software rendering"
//   while software rendering is already on rewrites the same value, and a button whose whole job
//   is to open a link has no state to change. Turning that list into a gate needs a product
//   judgement per control, so it prints under SETTINGS_SWEEP=1 and stays a finding list.
//
// What this does not read, and cannot: a control whose handler is inert until a timer fires,
// since fake timers are not installed; content rendered outside the panel through a Teleport;
// and a binding that both writes and hands back a curry, which looks like a healthy control.

import { mount, flushPromises } from "@vue/test-utils";
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from "vitest";
import { defineComponent, markRaw, nextTick, ref, type Component, type VNode } from "vue";
import "../testkit";
import { boot } from "../../i18n";
import { MockHub } from "../../port/mock_hub";
import { MockPort } from "../../port/mock";
import { mockVersionHub } from "../../port/mock_versions";
import type { AgentPort } from "../../port/port";
import type { HubPort } from "../../port/hub";
import type { SettingsProps } from "../SettingsProps";

const SECTIONS = import.meta.glob("./sections/*.vue", { eager: true, import: "default" }) as Record<string, Component>;
const PARTS = import.meta.glob("./parts/*.vue", { eager: true, import: "default" }) as Record<string, Component>;

/** Controls the sweep drives that owe no write, each with the reason it owes none. A sweep
 *  that skips quietly guards nothing, so every entry here is a claim about the product and has
 *  to read like one; an entry the sweep no longer meets fails below. */
const EXEMPT = new Map<string, string>([]);

/** The person-events this sweep can fire, and what firing one looks like. */
const FIRES: Record<string, () => Event> = {
  onClick: () => new MouseEvent("click", { bubbles: true, cancelable: true }),
  onDblclick: () => new MouseEvent("dblclick", { bubbles: true, cancelable: true }),
  onInput: () => new Event("input", { bubbles: true }),
  onChange: () => new Event("change", { bubbles: true }),
  onSubmit: () => new Event("submit", { bubbles: true, cancelable: true }),
  onKeyup: () => new KeyboardEvent("keyup", { key: "Enter", code: "Enter", bubbles: true, cancelable: true }),
  onKeydown: () => new KeyboardEvent("keydown", { key: "Enter", code: "Enter", bubbles: true, cancelable: true }),
  onFocus: () => new FocusEvent("focus"),
  onBlur: () => new FocusEvent("blur"),
};
const VALUE_EVENTS = new Set(["onInput", "onChange", "onBlur", "onFocus"]);
const FIELDS = /^(INPUT|TEXTAREA|SELECT)$/;
const TEXTUAL = new Set(["", "text", "search", "url", "email", "tel", "password", "number"]);

/** Vue keeps a host element's live invokers under an unregistered symbol, keyed by the raw prop
 *  name the template produced. Each invoker carries the current handler on `.value`, so this
 *  map is what the template actually bound — no dependence on anyone having marked the element
 *  with a data-action, and no listener replaced on the way. */
type Invoker = { value?: (...a: unknown[]) => unknown };
const invokersOf = (el: Element): Record<string, Invoker> | null => {
  for (const s of Object.getOwnPropertySymbols(el)) {
    if (String(s) !== "Symbol(_vei)") continue;
    return (el as unknown as Record<symbol, Record<string, Invoker>>)[s] ?? null;
  }
  return null;
};

/** The claim in one line, shared by the sweep and by the fixture that sharpens it: a control
 *  that wrote something is fine whatever it handed back; one that wrote nothing and produced a
 *  function is a curry the template dropped; one that wrote nothing else at all is inert. */
function verdict(wrote: boolean, returned: unknown): "wrote" | "discarded" | "inert" {
  if (wrote) return "wrote";
  return typeof returned === "function" ? "discarded" : "inert";
}

const opened: ReturnType<typeof mount>[] = [];
const met = new Set<string>();
beforeEach(() => boot());
afterEach(async () => {
  // A click on a control that opens a dialog leaves a transition in flight, and tearing the tree
  // down under it makes Vue read `subTree` off a component it has already released. The queue is
  // emptied before the unmount so the guard reports the panel's bindings, not the teardown.
  await new Promise((resolve) => setTimeout(resolve, 0));
  await flushPromises();
  while (opened.length > 0) opened.pop()?.unmount();
  vi.restoreAllMocks();
});

/** Wraps every method along an object's whole class chain so calls are counted rather than
 *  guessed at. Both ports are deep chains (workspace, sessions, hub …), so "did this control
 *  reach the kernel" is measured over all of it instead of a hand-picked list of routes. */
function counted<T extends object>(target: T, seen: string[]): T {
  const done = new Set<string>(["constructor"]);
  for (let p: object | null = Object.getPrototypeOf(target); p && p !== Object.prototype; p = Object.getPrototypeOf(p)) {
    for (const key of Object.getOwnPropertyNames(p)) {
      if (done.has(key)) continue;
      const desc = Object.getOwnPropertyDescriptor(p, key);
      if (!desc || typeof desc.value !== "function") continue;
      done.add(key);
      const real = desc.value as (...a: unknown[]) => unknown;
      Object.defineProperty(target, key, {
        configurable: true,
        value(...args: unknown[]) { seen.push(key); return real.apply(this, args); },
      });
    }
  }
  return target;
}

/** Puts a realistic value into a control and returns it, or null when the control holds no
 *  text. Mirrors what a person does, including choosing a different option — and typing what
 *  the box accepts: a field filtered through a digit parser writes back "" for an alphabetic
 *  probe, which reads as "nothing happened" only because the probe was a lie. */
function put(el: Element, prop: string): string | null {
  if (el instanceof HTMLSelectElement && VALUE_EVENTS.has(prop)) {
    const next = [...el.options].find((o) => o.value !== el.value && !o.disabled);
    if (!next) return null;
    el.value = next.value;
    return next.value;
  }
  if (el instanceof HTMLInputElement && (el.type === "checkbox" || el.type === "radio") && VALUE_EVENTS.has(prop)) {
    el.checked = !el.checked;
    return null;
  }
  if (el instanceof HTMLInputElement && !TEXTUAL.has(el.type)) return null;
  if ((el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) && VALUE_EVENTS.has(prop)) {
    const dicey = el.getAttribute("inputmode") === "numeric" || el.type === "number" || /^\d[\d.,\s-]*$/.test(el.value);
    const next = dicey ? String(1000 + Math.floor(Math.random() * 8999)) : `probe-${Math.random().toString(36).slice(2, 8)}`;
    el.value = next;
    return next;
  }
  return null;
}

/** A state reading shallow enough to take on every keystroke and deep enough to notice one:
 *  refs unwrapped, sets and maps enumerated, cycles cut, functions reduced to a mark.
 *  JSON.stringify answers "‹cyclic›" to a reactive tree, which would read a rewrite of the
 *  draft as no change — the one mistake this oracle is not allowed to make. */
function snap(v: unknown, depth: number, seen: WeakSet<object>): string {
  if (v === null || v === undefined) return String(v);
  const t = typeof v;
  if (t === "function") return "ƒ";
  if (t !== "object") return t === "string" ? JSON.stringify(v) : String(v);
  const o = v as Record<string, unknown>;
  if (o.__v_isRef) return snap(o.value, depth, seen);
  if (v instanceof Date) return v.toISOString();
  if (seen.has(v as object)) return "…";
  seen.add(v as object);
  if (depth <= 0) return "·";
  if (Array.isArray(v)) return `[${v.slice(0, 24).map((x) => snap(x, depth - 1, seen)).join(",")}]`;
  if (v instanceof Set) return `{${[...v].map((x) => snap(x, depth - 1, seen)).join(",")}}`;
  if (v instanceof Map) return `{${[...v].map(([k, x]) => `${String(k)}:${snap(x, depth - 1, seen)}`).join(",")}}`;
  const keys = Object.keys(o);
  if (!keys.length) return "∅";
  return `{${keys.slice(0, 40).map((k) => `${k}:${snap(o[k], depth - 1, seen)}`).join(",")}}`;
}
/** Vue keeps its own bookkeeping beside the component's state, and `_cache` fills on the first
 *  dispatch of any inline handler. Counting it as a write grades every curried binding as if it
 *  had landed, so these names are skipped: the digest answers whether the panel wrote, not
 *  whether the runtime remembered a function. */
const VUE_INTERNAL = new Set(["_cache", "__isScriptSetup"]);
const digest = (state: Record<string, unknown> | null | undefined): string => {
  if (!state) return "";
  const parts: string[] = [];
  for (const key of Object.keys(state)) {
    if (VUE_INTERNAL.has(key) || key.startsWith("$")) continue;
    const v = state[key];
    if (typeof v === "function" || typeof v === "symbol") continue;
    parts.push(`${key}=${snap(v, 3, new WeakSet<object>())}`);
  }
  return parts.join("|");
};

const componentName = (type: unknown): string => {
  const t = type as { name?: string; __name?: string };
  if (t && typeof t === "object" && (t.name || t.__name)) return t.name ?? t.__name!;
  if (typeof type === "function" && type.name) return type.name;
  return "component";
};

/** The rendered tree as Vue will paint it next: every field element with the `value` bound onto
 *  it, and every child component with the listener props its parent handed it. */
function readTree(instance: { subTree: VNode }) {
  const fields = new Map<Element, { bound: boolean; value: unknown }>();
  const emitters: { child: ChildInstance; name: string }[] = [];
  type ChildInstance = { subTree: VNode; emit: (ev: string, ...a: unknown[]) => void; vnode: { props?: Record<string, unknown> } };
  const visit = (n: VNode | VNode[] | null | undefined): void => {
    if (!n || typeof n !== "object") return;
    if (Array.isArray(n)) { n.forEach(visit); return; }
    const el = n.el as Element | null;
    if (typeof n.type === "string" && el && FIELDS.test(el.tagName)) {
      const props = (n.props ?? {}) as Record<string, unknown>;
      fields.set(el, { bound: "value" in props, value: props.value });
    }
    const child = n.component as ChildInstance | null;
    if (child) {
      emitters.push({ child, name: componentName(n.type) });
      visit(child.subTree);
    } else if (Array.isArray(n.children)) {
      visit(n.children as VNode[]);
    } else if (n.children && typeof n.children === "object") {
      visit(Object.values(n.children as Record<string, unknown>) as VNode[]);
    }
  };
  visit(instance.subTree);
  return { fields, emitters };
}

const label = (el: Element, event: string): string => {
  const action = el.getAttribute(`data-action-${event}`) ?? el.getAttribute("data-action");
  if (action && !action.includes("undefined")) return `${action}@${event}`;
  const who = el.id || (el as HTMLInputElement).ariaLabel || el.getAttribute("class") || "";
  return `${el.tagName.toLowerCase()}${who ? `[${who}]` : ""}@${event}`;
};

/** What tier two hands a child's listener. A panel's handler for a child event reads a *record*
 *  — a preset version, a composition, a session — not a DOM event, and a payload that is missing
 *  where a record belongs makes the panel mount a page built on nothing. The crash that follows
 *  reports this rig rather than the product, so the probe answers both shapes at once: it is a
 *  complete composition, and it carries itself under `definition` the way a version does. */
const probeRecord = (root: HTMLElement) => {
  const composition = {
    schemaVersion: 1, id: "user:probe", name: "probe", description: "probe",
    persona: { prefix: "", suffix: "", include_runtime_context: true },
    tools: { mode: "inherit" as const, members: [] }, skills: { mode: "inherit" as const, members: [] },
    mcp: { mode: "inherit" as const, members: [] }, extensions: { mode: "inherit" as const, members: [] },
    hooks: { mode: "inherit" as const, members: [] }, commands: { mode: "inherit" as const, members: [] },
  };
  return {
    ...composition, definition: composition,
    target: root, currentTarget: root, value: "probe-emit", key: "Enter",
    preventDefault: () => {}, stopPropagation: () => {},
    title: "probe", revision: "", digest: "", started: false, source: "probe",
    code: "probe", module: "probe", detail: "",
  };
};

/** Everything a panel can be pointed at, with a counter on it. */
function rig() {
  const portLog: string[] = [];
  const hubLog: string[] = [];
  const callbacks: Record<string, Mock<() => void>> = {};
  for (const key of ["onChanged", "onTheme", "onLook", "onContrast", "onWeight", "onClose", "onOpen", "onPick", "reloadThemes", "onSessionsRecovered", "onFailed", "onInstalled", "onRecovered"]) {
    callbacks[key] = vi.fn((): void => {});
  }
  const clipboard = vi.fn(async () => {});
  const port = markRaw(counted(new MockPort(), portLog)) as unknown as AgentPort;
  const hub = markRaw(counted(new MockHub(), hubLog)) as unknown as HubPort;
  const onError = vi.fn();
  const settingsProps: SettingsProps = {
    hub, onError, port, networkPort: port, localWorkspacePort: port,
    networkHost: "127.0.0.1:3737", status: null, theme: "auto", reloadThemes: callbacks.reloadThemes,
    onTheme: callbacks.onTheme, contrast: "", weight: "", onWeight: callbacks.onWeight,
    look: {} as never, onLook: callbacks.onLook, onContrast: callbacks.onContrast,
    onClose: callbacks.onClose, onChanged: callbacks.onChanged, at: "", workspaceRoot: "/srv/project",
  };
  // A section takes the one settings object; a part is handed the pieces it asks for by name,
  // so a part wanting something not listed here fails at the check in `sweep` instead of
  // rendering a page whose wiring is quietly absent.
  const give: Record<string, unknown> = {
    settingsProps, port, hub, onError, root: "/srv/project", workspaceRoot: "/srv/project",
    networkHost: settingsProps.networkHost, status: null, theme: "auto", contrast: "", weight: "",
    look: settingsProps.look, at: "", networkPort: port, localWorkspacePort: port,
    // Parts take the pieces by name rather than the whole settings object, so the callbacks and
    // the two ports they ask for are handed out here as well. A part that wants something else
    // still fails the check in `sweep`, which is the point: the rig grows when a panel grows.
    home: port, host: settingsProps.networkHost, start: "/srv/project", workspace: "/srv/project",
    canProject: true, modelRef: "", effort: "", name: "reasonix-2026-12-18.tar.gz",
    onChanged: callbacks.onChanged, onLook: callbacks.onLook, onTheme: callbacks.onTheme,
    onContrast: callbacks.onContrast, onWeight: callbacks.onWeight, onClose: callbacks.onClose,
    onPick: callbacks.onPick, reloadThemes: callbacks.reloadThemes,
    onFailed: vi.fn((_why: string) => {}), onInstalled: vi.fn(() => {}), onRecovered: vi.fn(() => {}),
    preview: vi.fn(async () => ({}) as never), apply: vi.fn(async () => ({}) as never),
    preselect: vi.fn(() => false),
    versions: vi.fn(async () => mockVersionHub()),
    pinVersion: vi.fn(async () => {}), goToVersion: vi.fn(async () => {}),
    cancelVersion: vi.fn(async () => {}), restartToVersion: vi.fn(async () => {}),
    onUpdateProgress: vi.fn(() => () => {}),
    versionNotes: vi.fn(async () => ({ version: "2.21.0", markdown: "## 变更\n- 一项\n\n<!-- lang:en -->\n## Changed\n- one", cached: false })),
    openExternal: vi.fn(async () => {}),
    label: "Segmented", value: "b", options: [["a", "A"], ["b", "B"]] as [string, string][],
    action: "seg.pick", disabled: false, pick: vi.fn(),
  };
  const called = () => Object.values(callbacks).reduce((n, f) => n + f.mock.calls.length, 0) + onError.mock.calls.length;
  return { portLog, hubLog, clipboard, called, port, hub, settingsProps, give };
}

type Result = { driven: number; discarded: string[]; inert: string[]; silent: string[]; exempted: string[]; met: string[]; dialogs: number; windows: number; empty: boolean };

/** Mounts one panel and drives every control it renders. Returns what it saw; the caller turns
 *  that into assertions, so the fixture at the bottom runs this same code rather than a
 *  friendlier copy of it. */
async function sweep(view: Component, prefix: string): Promise<Result> {
  // Panels copy, confirm and open windows, and jsdom has none of it: a handler dying on a
  // missing browser API is not the shape this guards, so the holes are filled before driving.
  const dialogs = { alert: 0, confirm: 0 };
  vi.spyOn(window, "alert").mockImplementation(() => { dialogs.alert++; });
  vi.spyOn(window, "confirm").mockImplementation(() => { dialogs.confirm++; return true; });
  const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);
  const r = rig();
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: r.clipboard } });

  const declared = Array.isArray((view as { props?: unknown }).props)
    ? (view as { props: string[] }).props
    : Object.keys((view as { props?: Record<string, unknown> }).props ?? {});
  const missing = declared.filter((key) => !(key in r.give));
  expect(missing, `${prefix} asks for props this sweep does not hand out — add them to rig() above`).toEqual([]);

  const wrapper = mount(view, { props: Object.fromEntries(declared.map((key) => [key, r.give[key]])), attachTo: document.body });
  opened.push(wrapper);
  await flushPromises();
  await nextTick();
  await flushPromises();

  const root = (wrapper.element.nodeType === 1 ? wrapper.element : wrapper.element.parentElement) as HTMLElement;
  const instance = (wrapper.vm as unknown as { $: { subTree: VNode; setupState: Record<string, unknown>; props: Record<string, unknown> } }).$;
  const observer = new MutationObserver(() => {});
  observer.observe(root, { childList: true, subtree: true, attributes: true, characterData: true });
  observer.takeRecords();

  const discarded: string[] = [];
  const inert: string[] = [];
  const silent: string[] = [];
  const exempted: string[] = [];
  const seen: string[] = [];
  let driven = 0;

  // A dispatched DOM event bubbles to the wrapper root, and test-utils reads a bubbling native
  // event as an emitted one. Left in the signal, the first keystroke of each type would count as
  // a write the component never made — precisely the hole a curried binding falls into. The event
  // being driven is therefore excluded from that channel and from nothing else.
  const counts = (driven?: string) => ({
    port: r.portLog.length, hub: r.hubLog.length, clip: r.clipboard.mock.calls.length, callbacks: r.called(),
    emitted: Object.keys(wrapper.emitted()).filter((key) => key !== driven).length,
    state: digest(instance.setupState) + digest(instance.props),
  });
  type Counts = ReturnType<typeof counts>;
  const wrote = (before: Counts, painted: boolean, echoed: boolean, driven?: string) => {
    const now = counts(driven);
    return echoed || painted || now.port > before.port || now.hub > before.hub || now.clip > before.clip ||
      now.callbacks > before.callbacks || now.emitted > before.emitted || now.state !== before.state;
  };
  const settle = async () => { await flushPromises(); await nextTick(); await flushPromises(); };

  // Tier one: handlers the template attached to a real element. The invoker's `.value` is
  // wrapped instead of replaced, so Vue's own listener, its modifiers and its bookkeeping stay
  // in place and one dispatch answers both questions.
  for (const el of [root, ...root.querySelectorAll("*")]) {
    const map = invokersOf(el);
    if (!map) continue;
    for (const prop of Object.keys(map).filter((k) => k in FIRES).sort()) {
      const event = prop.slice(2).toLowerCase();
      const id = `${prefix}#${label(el, event)}`;
      seen.push(id);
      if (EXEMPT.has(id)) { exempted.push(`${id} — ${EXEMPT.get(id)}`); continue; }
      // An earlier control's write can retire this element — a dialog closed, a row collapsed, a
      // list re-keyed. Dispatching at a node no longer in the tree makes Vue patch an instance it
      // has released, which reports the runtime's confusion as though the panel had failed.
      if (!el.isConnected) break;
      const invoker = map[prop];
      const real = invoker.value;
      if (typeof real !== "function") continue;
      const typed = put(el, prop);
      let returned: unknown;
      let calls = 0;
      invoker.value = (e: unknown) => { calls++; returned = real(e); };
      const before = counts(event);
      observer.takeRecords();
      el.dispatchEvent(FIRES[prop]());
      await settle();
      invoker.value = real;
      driven++;
      if (!calls) { silent.push(`${id} <${el.tagName.toLowerCase()}> — the event never reached the handler`); continue; }
      const painted = observer.takeRecords().length > 0;
      // The tell for a field: the component now renders the value back. A swallowed handler
      // leaves the value it bound before the keystroke.
      const field = readTree(instance).fields.get(el);
      const echoed = typed !== null && !!field && field.bound && field.value === typed;
      const grade = verdict(wrote(before, painted, echoed, event), returned);
      if (grade === "discarded") discarded.push(`${id} <${el.tagName.toLowerCase()} ${event}> — produced a function, wrote nothing`);
      else if (grade === "inert") inert.push(`${id} <${el.tagName.toLowerCase()}${typed === null ? "" : ` bound="${field && field.bound ? String(field.value) : "(no :value)"}`}>`);
    }
  }

  // Tier two: listeners bound to a child component (`@update="…"`). Only a v-on-shaped prop is
  // read — `onX`, camelCase, which is what the compiler emits for a listener — because a
  // hand-passed `:on-callback="…"` prop is an argument to an API rather than a person's event,
  // and what it returns means something to whoever asked. Only DISCARDED is claimed here: what
  // a custom announcement owes the parent is a product decision this sweep has no business
  // guessing, so an inert one is not reported rather than being exempted by the hundred.
  for (const { child, name } of readTree(instance).emitters) {
    const listeners = Object.keys(child.vnode.props ?? {})
      .filter((k) => /^on[A-Z]/.test(k) && !/^onVnode/.test(k) && typeof (child.vnode.props as Record<string, unknown>)[k] === "function")
      .sort();
    for (const prop of listeners) {
      const raw = prop.slice(2);
      const event = `${raw[0].toLowerCase()}${raw.slice(1)}`;
      const id = `${prefix}#${name}.${prop}`;
      seen.push(id);
      if (EXEMPT.has(id)) { exempted.push(`${id} — ${EXEMPT.get(id)}`); continue; }
      const live = (child.vnode.props as Record<string, unknown>)[prop] as (...a: unknown[]) => unknown;
      let returned: unknown;
      let calls = 0;
      (child.vnode.props as Record<string, unknown>)[prop] = (...a: unknown[]) => { calls++; returned = live(...a); };
      const before = counts();
      observer.takeRecords();
      child.emit(event, probeRecord(root));
      await settle();
      (child.vnode.props as Record<string, unknown>)[prop] = live;
      driven++;
      if (!calls) continue;
      const painted = observer.takeRecords().length > 0;
      if (verdict(wrote(before, painted, false), returned) === "discarded") {
        discarded.push(`${id} (component listener) — produced a function, wrote nothing`);
      }
    }
  }

  observer.disconnect();
  return {
    driven, discarded, inert, silent, exempted, met: seen, empty: root.childElementCount === 0,
    dialogs: dialogs.alert + dialogs.confirm, windows: openSpy.mock.calls.length,
  };
}

const CASES = [
  ...Object.entries(SECTIONS).map(([path, view]) => ({ kind: "section", path, view })),
  ...Object.entries(PARTS).map(([path, view]) => ({ kind: "part", path, view })),
];

/** Panels that offer no person-facing control to drive, each with what it is instead. A page
 *  earns a place here by rendering nothing clickable, so the sweep asserts the opposite of the
 *  rule elsewhere: drive exactly zero here, and fail if this claim stops being true. */
const NO_CONTROLS = new Map<string, string>([
  ["./sections/advanced.vue", "a declared list of what is not in this version yet"],
  ["./parts/data-upload-usage.vue", "figures only; the panel has nothing to set"],
  ["./parts/look-shortcut.vue", "the recorder renders only inside the desktop shell, never a tab"],
  ["./parts/data-remote-public.vue", "a readout of the kernel's reachability state; the door's switch is the phone block's"],
]);

describe.each(CASES)("the controls of $path", ({ kind, path, view }) => {
  it("each one writes somewhere", async () => {
    const out = await sweep(view, path);
    for (const id of out.met) met.add(id);
    if (process.env.SETTINGS_SWEEP) {
      console.log(`${path}: driven=${out.driven} discarded=${out.discarded.length} inert=${out.inert.length} silent=${out.silent.length} exempt=${out.exempted.length} dialogs=${out.dialogs} windows=${out.windows}`);
      for (const line of [...out.discarded, ...out.inert, ...out.silent, ...out.exempted]) console.log(`   ${line}`);
    }
    const claimed = NO_CONTROLS.get(path);
    expect(out.empty, `${kind} ${path} rendered an empty page — nothing here could be tested`).toBe(false);
    if (claimed) {
      expect(out.driven, `${kind} ${path} is claimed to hold no control (${claimed}), yet ${out.driven} were driven — drop the claim`).toBe(0);
    } else {
      expect(out.driven, `${kind} ${path}: no control was driven — a guard that reads nothing passes over anything`).toBeGreaterThan(0);
    }
    expect(out.discarded, `${kind} ${path}: these bindings threw the write away\n${out.discarded.join("\n")}`).toEqual([]);
    expect(out.silent, `${kind} ${path}: these handlers were attached but never ran\n${out.silent.join("\n")}`).toEqual([]);
  });
});

// A claim about a panel is a claim about a file that can be renamed. If the sweep no longer runs
// the panel, its exemption is not a shield but a fossil.
describe("the control-free list", () => {
  it("only names panels this sweep runs", () => {
    const stale = [...NO_CONTROLS.keys()].filter((path) => !CASES.some((c) => c.path === path));
    expect(stale, `claimed control-free but never swept: ${stale.join(", ")}`).toEqual([]);
  });
});

// An exemption the sweep no longer meets is a free pass being widened: either the control is
// gone or it is reached under another name, and the claim has to be re-read rather than left.
describe("the exemption list", () => {
  it("only holds controls this sweep actually met", () => {
    const stale = [...EXEMPT.keys()].filter((id) => !met.has(id));
    expect(stale, `exempted but never met: ${stale.join(", ")}`).toEqual([]);
  });
});

// A green sweep would also be what a blind probe produces, so the bug is planted here and run
// through the same `sweep`: the curried binding must come back as DISCARDED and the corrected
// binding next to it must come back clean. Both halves matter — a probe that fires on the
// healthy control is reporting a shape rather than the missing write.
describe("the sweep's own sharpness", () => {
  it("catches a curried binding bound as an inline expression", async () => {
    const Fixture = defineComponent({
      setup() {
        const held = ref("");
        const text = (key: string) => (e: Event) => { held.value = `${key}:${(e.target as HTMLInputElement).value}`; };
        const plain = (key: string, e: Event) => { held.value = `${key}:${(e.target as HTMLInputElement).value}`; };
        return { held, text, plain };
      },
      template: `<div><input data-action="fixture.curried" :value="held" @input="text('x')" /><input data-action="fixture.fixed" :value="held" @input="plain('y', $event)" /></div>`,
    });
    const out = await sweep(Fixture, "fixture");
    expect(out.discarded, `the planted curry went unnoticed — driven=${out.driven} silent=${out.silent.length} inert=${out.inert.length}`).toEqual([
      "fixture#fixture.curried@input <input input> — produced a function, wrote nothing",
    ]);
    expect(out.inert, "the healthy binding was reported too, so the reading is shape not behaviour").toEqual([]);
    expect(out.driven).toBe(2);
  });
});
