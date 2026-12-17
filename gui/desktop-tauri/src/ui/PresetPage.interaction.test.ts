// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { mount, type VueWrapper } from "@vue/test-utils";
import { defineComponent, h, onMounted } from "vue";
import "./testkit";
import { t } from "../i18n";
import { builtinCompositions, type AgentPresetCatalog } from "../port/composition";
import type { AgentPort } from "../port/port";
import PresetPage from "./PresetPage.vue";

afterEach(() => {
  while (mounted.length > 0) mounted.pop()?.unmount();
  document.body.innerHTML = "";
});

const mounted: VueWrapper[] = [];

// The editor is another lane's component and holds nothing this dialog needs; it
// only has to report an invalid draft, which is one of the two ways the page
// becomes dirty.
const Editor = defineComponent({
  name: "CompositionEditor",
  props: { draft: { type: Object, required: true }, modules: {}, disabled: {}, creating: {} },
  emits: ["validity-change", "change"],
  setup(_props, { emit }) {
    onMounted(() => emit("validity-change", false));
    return () => h("div", { class: "stub-editor" });
  },
});

const sheet = () => {
  const base = builtinCompositions()[0];
  const wrapper = mount(PresetPage, {
    props: {
      entry: { definition: { ...base, id: "user:mine", name: "Mine", description: "" }, version: null, source: "user:mine" },
      catalog: { presets: [], default: "", diagnostics: [] } as AgentPresetCatalog,
      port: {} as AgentPort,
      onClose: () => {},
      onSaved: () => {},
      onDeleted: () => {},
      onCopy: () => {},
      onPersona: () => {},
    },
    global: { stubs: { CompositionEditor: Editor, PresetActions: true } },
    attachTo: document.body,
  });
  mounted.push(wrapper);
  return wrapper;
};

/** The confirm sheet is teleported to the body, so it lives outside the wrapper's
 *  own element and is read from the document. */
const dialog = () => document.querySelector<HTMLElement>('[role="alertdialog"]')!;

const tab = (shift = false) => {
  document.activeElement!.dispatchEvent(
    new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true, shiftKey: shift }),
  );
};

describe("leaving an unsaved preset", () => {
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
    const back = wrapper.get(".preset-back").element as HTMLButtonElement;

    // Focus opens on the way out, the dialog's own last stop: Tab wraps to the
    // first rather than leaving for the page the sheet covers, and Shift+Tab off
    // that first stop comes back to the last.
    tab();
    expect(document.activeElement, "Tab off the last control stays in the dialog").toBe(stops[0]);
    tab(true);
    expect(document.activeElement, "Shift+Tab off the first control stays in the dialog").toBe(stops[stops.length - 1]);

    // And a focus left on the page behind — the covered form's own back button —
    // is pulled back into the dialog on the next Tab.
    back.focus();
    tab();
    expect(asked.contains(document.activeElement), "the covered page is not a tab stop while the confirm is up").toBe(true);
  });

  it("puts the keyboard on the way out rather than on the discard", async () => {
    const wrapper = sheet();
    await wrapper.get('[data-action="agent-preset.leave"]').trigger("click");
    const asked = dialog();
    const at = document.activeElement as HTMLElement;
    expect(asked.contains(at), "focus opens inside the confirm, not behind it").toBe(true);
    expect(at.textContent).toContain(t("persona.keep_editing"));
  });
});
