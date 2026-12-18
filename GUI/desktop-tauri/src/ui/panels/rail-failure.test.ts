// @vitest-environment jsdom
//
// What a rail panel says when its own read is refused. The transport's `message`
// is a path and a number kept for the logs (port/http_error.ts), so the panel's
// alert carries what the kernel said in the reader's language. The pane-level
// notice still fires: it is the one with the report button, and it is a single
// slot any later failure replaces — the pairing Cache.vue and Jobs.vue already do.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { mount, flushPromises, type VueWrapper } from "@vue/test-utils";
import type { Component } from "vue";
import "../testkit";
import { boot, t } from "../../i18n";
import { HttpError } from "../../port/http_error";
import type { AgentPort } from "../../port/port";
import AgentsPanel from "./Agents.vue";
import CostPanel from "./Cost.vue";
import ExtensionsPanel from "./Extensions.vue";
import RuntimePanel from "./Runtime.vue";

beforeEach(() => boot());

const opened: VueWrapper[] = [];
afterEach(() => { while (opened.length > 0) opened.pop()?.unmount(); });

// A coded refusal, as the kernel answers one: the status and the path ride in
// `message`, which is the English fallback nobody in front of this window reads.
const refused = (code: string) => new HttpError(403, "GET /api/v1/sessions/s1/status: 403 Forbidden", { code });

function draw(component: Component, props: Record<string, unknown>) {
  const wrapper = mount(component, { props });
  opened.push(wrapper);
  return wrapper;
}

describe("a rail panel whose read is refused", () => {
  const cases: [string, () => AgentPort, Component, string][] = [
    ["Agents", () => ({ subagents: vi.fn(async () => { throw refused("subagent.not_owned"); }), processes: vi.fn(async () => []) }) as unknown as AgentPort, AgentsPanel, "kernel.that_sub_agent_belongs_to"],
    ["Cost", () => ({ status: vi.fn(async () => { throw refused("session.unknown"); }), balance: vi.fn(async () => null) }) as unknown as AgentPort, CostPanel, "kernel.no_such_conversation"],
    ["Extensions", () => ({ extensionSurfaces: vi.fn(async () => { throw refused("surface.replay_unreadable"); }) }) as unknown as AgentPort, ExtensionsPanel, "kernel.the_extension_surface_history_could"],
    ["Runtime", () => ({ status: vi.fn(async () => { throw refused("session.unknown"); }) }) as unknown as AgentPort, RuntimePanel, "kernel.no_such_conversation"],
  ];

  it.each(cases)("%s says what the kernel refused, not where the request went", async (_name, port, component, said) => {
    const onError = vi.fn();
    const wrapper = draw(component, { port: port(), onError });
    await flushPromises();
    const alert = wrapper.get('[role="alert"]');
    expect(alert.text()).toBe(t(said));
    expect(alert.text()).not.toContain("/api/v1");
    expect(onError).toHaveBeenCalledTimes(1);
  });
});

describe("the extensions panel's short replay", () => {
  it("does not promise a number the replay never sent", async () => {
    const port = {
      extensionSurfaces: vi.fn(async () => ({ surfaces: [], incomplete: "dropped" as const })),
    } as unknown as AgentPort;
    const wrapper = draw(ExtensionsPanel, { port, onError: () => {}, surfaces: 4 });
    await flushPromises();
    // The kernel's replay answers only that a surface frame was refused
    // (port/surface_replay.ts), so the line says that much and no more.
    expect(wrapper.get("p.ctxnote").text()).toBe(t("chat.some_extension_surfaces_may_not"));
  });
});
