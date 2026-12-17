// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { mount, type VueWrapper } from "@vue/test-utils";
import { defineComponent, h, onMounted } from "vue";
import "./testkit";
import { t } from "../i18n";
import type { AgentPort } from "../port/port";
import PresetPersonaPage from "./PresetPersonaPage.vue";

afterEach(() => {
  while (mounted.length > 0) mounted.pop()?.unmount();
  document.body.innerHTML = "";
});

const mounted: VueWrapper[] = [];

// The editor pane is another lane's component and holds nothing this dialog needs;
// it only has to say the draft moved, which is what makes leaving ask first.
const Panel = defineComponent({
  name: "Persona",
  props: {
    port: { type: Object, required: true },
    onDirtyChange: { type: Function, required: true },
    onBusyChange: { type: Function, required: true },
    onSaved: { type: Function, required: true },
  },
  setup(props) {
    onMounted(() => props.onDirtyChange(true));
    return () => h("div", { class: "stub-persona" });
  },
});

const sheet = () => {
  const wrapper = mount(PresetPersonaPage, {
    props: { port: {} as AgentPort, onClose: () => {} },
    global: { stubs: { Persona: Panel } },
    attachTo: document.body,
  });
  mounted.push(wrapper);
  return wrapper;
};

/** Teleported to the body, so it sits outside the wrapper's own element. */
const dialog = () => document.querySelector<HTMLElement>('[role="alertdialog"]')!;

const tab = (shift = false) => {
  document.activeElement!.dispatchEvent(
    new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true, shiftKey: shift }),
  );
};

describe("leaving an unsaved persona", () => {
  it("names the confirm dialog with the heading it draws", async () => {
    const wrapper = sheet();
    await wrapper.get('[data-action="agent-preset.leave"]').trigger("click");
    const asked = dialog();
    const namedBy = asked.getAttribute("aria-labelledby");
    expect(namedBy, "an unnamed alertdialog reads as nothing at all").toBeTruthy();
    expect(document.getElementById(namedBy!)?.textContent).toBe(t("persona.discard_unsaved_changes"));
    expect(asked.getAttribute("aria-modal")).toBe("true");
  });

  it("holds Tab inside the confirm instead of letting it walk back into the page", async () => {
    const wrapper = sheet();
    await wrapper.get('[data-action="agent-preset.leave"]').trigger("click");
    const asked = dialog();
    const stops = [...asked.querySelectorAll<HTMLElement>("button")];

    tab();
    expect(document.activeElement, "Tab off the last control stays in the dialog").toBe(stops[0]);
    tab(true);
    expect(document.activeElement, "Shift+Tab off the first control stays in the dialog").toBe(stops[stops.length - 1]);

    const back = wrapper.get(".preset-back").element as HTMLButtonElement;
    back.focus();
    tab();
    expect(asked.contains(document.activeElement), "the covered page is not a tab stop while the confirm is up").toBe(true);
  });

  it("puts the keyboard on the way out rather than on the discard", async () => {
    const wrapper = sheet();
    await wrapper.get('[data-action="agent-preset.leave"]').trigger("click");
    const at = document.activeElement as HTMLElement;
    expect(dialog().contains(at), "focus opens inside the confirm, not behind it").toBe(true);
    expect(at.textContent).toContain(t("persona.keep_editing"));
  });
});
