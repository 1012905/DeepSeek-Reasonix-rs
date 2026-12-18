<script lang="ts">
import { computed, defineComponent, h, inject, ref, watch, type PropType } from "vue";
import { CompositionNewContext } from "./CompositionNewContext";
import type { AgentPort } from "../port/port";
import type { AgentPresetCatalog, CompositionSummary } from "../port/composition";
import { Picker, type MenuItem } from "./Menu.vue";
import StudioIcon from "./StudioIcon.vue";
import { t } from "../i18n";
import { reason } from "../i18n/kernel";
import { useShowsCompositionPicker } from "../state/compositionPicker";

const MANAGE = "__manage";

function compositionName(id: string, name: string): string {
  return id.startsWith("builtin:") ? t(name) : name;
}

function compositionSource(id: string): string {
  return t(id.startsWith("builtin:") ? "common.built_in" : id.startsWith("project:") ? "common.project" : "persona.personal");
}

export default defineComponent({
  name: "AgentCompositionPicker",
  props: {
    port: { type: Object as PropType<AgentPort>, required: true },
    binding: { type: Object as PropType<CompositionSummary | null | undefined>, default: undefined },
    locked: { type: Boolean, default: undefined },
    running: { type: Boolean, required: true },
    onChanged: { type: Function as PropType<() => void>, required: true },
    onSettings: { type: Function as PropType<() => void>, required: true },
    onError: { type: Function as PropType<(e: unknown) => void>, required: true },
  },
  setup(props) {
    const catalog = ref<AgentPresetCatalog | null>(null);
    const current = ref<CompositionSummary | null>(null);
    const busy = ref(false);
    const unavailable = ref(false);
    const enabled = useShowsCompositionPicker();
    const createNew = inject(CompositionNewContext, null);

    function load() {
      if (!enabled.value) return;
      unavailable.value = false;
      Promise.all([props.port.agentPresets(), props.port.agentComposition()]).then(([list, binding]) => {
        catalog.value = list;
        current.value = binding;
      }).catch(() => { unavailable.value = true; });
    }

    watch([enabled, () => props.running, () => props.binding?.digest, () => props.binding?.started], load, { immediate: true });

    const selected = computed(() => catalog.value?.presets.find((v) => v.definition.id === (current.value?.id ?? "builtin:general"))?.definition);
    const isLocked = computed(() => props.running || !!props.locked || !!current.value?.started);
    const currentId = computed(() => current.value?.id ?? "builtin:general");
    const label = computed(() => current.value ? compositionName(current.value.id, current.value.name) : t(selected.value?.name ?? "persona.everyday_partner"));

    const items = computed<MenuItem[]>(() => {
      if (!catalog.value) return [];
      const rows: MenuItem[] = isLocked.value && !createNew ? [] : catalog.value.presets.map(({ definition }) => ({
        value: definition.id,
        label: compositionName(definition.id, definition.name),
        meta: compositionSource(definition.id),
        desc: definition.id.startsWith("builtin:") ? t(definition.description) : definition.description,
        right: isLocked.value ? t(definition.id === currentId.value ? "common.now" : "common.start_a_new_session") : undefined,
        disabled: busy.value,
      }));
      rows.push({ value: MANAGE, label: `${t("persona.manage_agent_presets")}…`, plain: true, divide: true });
      return rows;
    });

    function choose(id: string) {
      if (id === MANAGE) { props.onSettings(); return; }
      if (busy.value) return;
      if (isLocked.value) { if (id !== currentId.value) createNew?.(id); return; }
      busy.value = true;
      props.port.selectAgentComposition(id).then((binding) => {
        current.value = binding;
        props.onChanged();
      }).catch((e) => props.onError(reason(e))).finally(() => { busy.value = false; });
    }

    return () => {
      if (!enabled.value) return null;
      if (unavailable.value) {
        return h("button", {
          class: "mode composition-trigger unavailable",
          "data-action": "agent-composition.unavailable",
          onClick: props.onSettings,
        }, t("persona.agent_presets_unavailable"));
      }
      if (!catalog.value) return null;

      const triggerLabel = [
        isLocked.value ? h(StudioIcon, { name: "lock" }) : null,
        h("span", { class: "nm" }, label.value),
        !isLocked.value ? h(StudioIcon, { name: "down" }) : null,
      ].filter(Boolean);

      const ariaLabelStr = [
        `${t("persona.agent_composition")}：${label.value}`,
        current.value ? compositionSource(current.value.id) : "",
        isLocked.value ? t("persona.locked") : "",
      ].filter(Boolean).join(" · ");

      const triggerTitle = isLocked.value
        ? t("persona.this_conversation_has_started_and")
        : selected.value?.description
          ? (selected.value.id.startsWith("builtin:") ? t(selected.value.description) : selected.value.description)
          : t("persona.choose_an_agent_composition_before");

      const head = [
        isLocked.value ? h("p", { class: "composition-menu-note" }, t("persona.this_conversation_has_started_and")) : null,
        current.value && current.value.resourceMode !== "live" ? h("p", { class: "composition-menu-note" }, t("persona.resources_fixed_to_a_saved")) : null,
      ].filter(Boolean);

      const menuTitle = [
        h("b", t("persona.agent_presets")),
        h("small", t(isLocked.value ? "persona.locked" : "persona.switch_before_the_first_message")),
      ];

      return h("span", { class: "composition-picker" }, [
        h(Picker, {
          className: isLocked.value ? "mode composition-trigger locked" : "mode composition-trigger",
          menuClassName: "composer-menu composition-menu",
          ariaLabel: ariaLabelStr,
          "data-action": (id: string) => id === MANAGE ? "agent-composition.manage" : isLocked.value ? "agent-composition.new" : "agent-composition.select",
          title: triggerTitle,
          pending: busy.value,
          items: items.value,
          current: currentId.value,
          onPick: choose,
          place: "bottom",
          label: triggerLabel,
          menuTitle,
          head: head.length ? h("span", head) : undefined,
        }),
        current.value?.unavailable
          ? h("span", { role: "alert", title: current.value.unavailable }, t("persona.composition_resources_are_unavailable_this"))
          : null,
      ]);
    };
  },
});
</script>
