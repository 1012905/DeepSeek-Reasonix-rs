<script setup lang="ts">
import { computed, nextTick, ref, useId, watch, watchEffect } from "vue";
import { Teleport } from "vue";
import { t } from "../i18n";
import type { CompositionChoice, CompositionKind, CompositionModule } from "../port/composition";
import StudioIcon from "./StudioIcon.vue";
import { useDismiss } from "./dismiss";
import { beside, pinToViewport, useFollow, zoom } from "./place";

const props = defineProps<{
  kind: CompositionKind;
  label: string;
  choices: CompositionChoice[];
  members: CompositionModule[];
  disabled: boolean;
}>();

const emit = defineEmits<{ change: [members: CompositionModule[]] }>();

const open = ref(false);
const query = ref("");
const trigger = ref<HTMLButtonElement | null>(null);
const panel = ref<HTMLDivElement | null>(null);
const search = ref<HTMLInputElement | null>(null);
const all = ref<HTMLInputElement | null>(null);
const id = useId();

const visible = computed(() => open.value && !props.disabled);

const close = () => {
  open.value = false;
  trigger.value?.focus();
};

const place = () => {
  if (!panel.value || !trigger.value) return;
  const rect = trigger.value.getBoundingClientRect();
  pinToViewport(panel.value, rect.left, beside(rect, panel.value.offsetHeight * zoom(), innerHeight, "below", 6), 12);
};

useFollow(visible, place, query, { anchor: trigger, container: panel });
useDismiss(visible, panel, close, trigger);

watch(() => props.disabled, (d) => { if (d) open.value = false; });
watch(visible, (v) => { if (v) nextTick(() => search.value?.focus()); });

watchEffect(() => {
  if (!visible.value || !panel.value) return;
  const observer = new ResizeObserver(place);
  observer.observe(panel.value);
  return () => observer.disconnect();
});

const selected = computed(() => new Set(props.members.map((m) => m.id)));
const unique = computed(() => [...new Map(props.choices.map((c) => [c.id, c])).values()]);
const needle = computed(() => query.value.trim().toLocaleLowerCase());
const shown = computed(() => unique.value.filter((c) => `${c.id} ${c.description ?? ""}`.toLocaleLowerCase().includes(needle.value)));
const count = computed(() => shown.value.filter((c) => selected.value.has(c.id)).length);

watchEffect(() => {
  if (all.value) all.value.indeterminate = count.value > 0 && count.value < shown.value.length;
});

function toggle(items: CompositionChoice[], checked: boolean) {
  const ids = new Set(items.map((item) => item.id));
  emit("change", checked
    ? [...props.members, ...items.filter((item) => !selected.value.has(item.id)).map((item) => ({ id: item.id }))]
    : props.members.filter((m) => !ids.has(m.id)));
}

function navigate(event: KeyboardEvent) {
  const stops = Array.from(panel.value?.querySelectorAll<HTMLElement>("button:not(:disabled), input:not(:disabled)") ?? []);
  if (event.key === "Tab") {
    const at = stops.indexOf(document.activeElement as HTMLElement);
    if ((event.shiftKey && at === 0) || (!event.shiftKey && at === stops.length - 1)) {
      event.preventDefault();
      (event.shiftKey ? stops[stops.length - 1] : stops[0])?.focus();
    }
  }
  if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
  const rows = Array.from(panel.value?.querySelectorAll<HTMLInputElement>(".composition-choice input") ?? []);
  if (!rows.length) return;
  const at = rows.indexOf(document.activeElement as HTMLInputElement);
  event.preventDefault();
  rows[at < 0 ? event.key === "ArrowDown" ? 0 : rows.length - 1 : (at + (event.key === "ArrowDown" ? 1 : -1) + rows.length) % rows.length]?.focus();
}

const SOURCES = ["builtin", "custom", "unknown"] as const;

const name = computed(() => `${props.label} ${t("persona.add_module")}`);
</script>

<template>
  <button
    ref="trigger"
    type="button"
    class="composition-module-trigger"
    data-action="agent-preset.module-choose"
    :data-target="kind"
    :aria-label="name"
    aria-haspopup="dialog"
    :aria-expanded="visible"
    :aria-controls="visible ? id : undefined"
    :disabled="disabled"
    @click="() => { if (visible) close(); else { query = ''; open = true; } }"
  >
    <span>{{ t("persona.add_module") }} · {{ t("persona.n_selected", { n: members.length }) }}</span>
    <StudioIcon name="down" />
  </button>

  <Teleport v-if="visible" to="body">
    <div :id="id" ref="panel" class="composition-module-picker" role="dialog" :aria-label="name" aria-modal="true"
      data-action-keydown="agent-preset.module-navigate" @keydown="navigate">
      <div class="composition-picker-tools">
        <label class="composition-select-all">
          <input ref="all" type="checkbox" :checked="shown.length > 0 && count === shown.length" :disabled="!shown.length"
            data-action-change="agent-preset.module-select-all" :data-target="kind"
            @change="(e) => toggle(shown, (e.target as HTMLInputElement).checked)" />
          {{ t(needle ? "persona.select_all_results_n" : "persona.select_all_n", { n: shown.length }) }}
        </label>
        <button type="button" class="composition-picker-action" :disabled="!members.length"
          data-action="agent-preset.module-clear" :data-target="kind" @click="$emit('change', [])">
          {{ t("common.clear") }}
        </button>
      </div>
      <div class="composition-picker-search">
        <StudioIcon name="search" />
        <input ref="search" type="search" :aria-label="t('persona.search_modules')"
          :placeholder="t('persona.search_module_names_or_descriptions')"
          data-action-change="agent-preset.module-search" :data-target="kind"
          :value="query" @input="query = ($event.target as HTMLInputElement).value" />
      </div>
      <div class="composition-picker-list">
        <template v-for="source in SOURCES" :key="source">
          <div v-if="shown.filter(c => (c.source === 'builtin' || c.source === 'custom' ? c.source : 'unknown') === source).length > 0"
            role="group" :aria-label="t(source === 'builtin' ? 'common.built_in' : source === 'custom' ? 'common.custom' : 'persona.unclassified')"
            class="composition-picker-group">
            <div class="composition-picker-group-heading">
              <strong>{{ t(source === "builtin" ? "common.built_in" : source === "custom" ? "common.custom" : "persona.unclassified") }}</strong>
              <small>{{ t("persona.selected_total_selected", {
                selected: shown.filter(c => (c.source === "builtin" || c.source === "custom" ? c.source : "unknown") === source && selected.has(c.id)).length,
                total: shown.filter(c => (c.source === "builtin" || c.source === "custom" ? c.source : "unknown") === source).length,
              }) }}</small>
              <button type="button" class="composition-picker-action"
                :data-action="`agent-preset.module-select-group`" :data-target="`${kind}:${source}`"
                @click="() => {
                  const items = shown.filter(c => (c.source === 'builtin' || c.source === 'custom' ? c.source : 'unknown') === source);
                  const chosen = items.filter(item => selected.has(item.id)).length;
                  toggle(items, chosen !== items.length);
                }">
                {{ t(shown.filter(c => (c.source === "builtin" || c.source === "custom" ? c.source : "unknown") === source && selected.has(c.id)).length ===
                     shown.filter(c => (c.source === "builtin" || c.source === "custom" ? c.source : "unknown") === source).length
                   ? "persona.deselect_group" : "persona.select_group") }}
              </button>
            </div>
            <label v-for="(item, index) in shown.filter(c => (c.source === 'builtin' || c.source === 'custom' ? c.source : 'unknown') === source)"
              :key="item.id" class="composition-choice">
              <input type="checkbox" :aria-label="item.id"
                :aria-describedby="item.description ? `${id}-${source}-${index}` : undefined"
                :checked="selected.has(item.id)"
                data-action-change="agent-preset.module-toggle" :data-target="`${kind}:${item.id}`"
                @change="(e) => toggle([item], (e.target as HTMLInputElement).checked)" />
              <StudioIcon :name="source === 'builtin' ? 'code' : 'layers'" />
              <span class="composition-choice-name">{{ item.id }}</span>
              <span v-if="item.description" class="composition-choice-description"
                :id="`${id}-${source}-${index}`" :title="item.description">{{ item.description }}</span>
            </label>
          </div>
        </template>
        <p v-if="!shown.length" class="composition-picker-empty">
          {{ t(unique.length ? "persona.no_matching_modules" : "persona.no_modules_available") }}
        </p>
      </div>
      <div class="composition-picker-footer">
        <span aria-live="polite">{{ t("persona.n_selected", { n: members.length }) }}</span>
        <button type="button" class="btn" data-primary="" data-action="agent-preset.module-done" @click="close">
          {{ t("common.done") }}
        </button>
      </div>
      <p class="composition-picker-note">{{ t("persona.select_all_includes_current_results") }}</p>
    </div>
  </Teleport>
</template>
