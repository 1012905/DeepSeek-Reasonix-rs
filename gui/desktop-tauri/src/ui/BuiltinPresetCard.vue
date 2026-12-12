<script setup lang="ts">
import { ref, useId } from "vue";
import type { AgentPresetVersion } from "../port/composition";
import { t } from "../i18n";
import StudioIcon from "./StudioIcon.vue";

const props = defineProps<{
  version: AgentPresetVersion;
  selected: boolean;
  onDefault: () => void;
  onSelect: () => void;
  onCopy: () => void;
}>();

const usage = ref(false);
const helpId = useId();
const d = props.version.definition;
const name = d.id.startsWith("builtin:") ? t(d.name) : d.name;
</script>

<template>
  <article class="composition-builtin-card" :data-selected="selected ? '' : undefined">
    <button type="button" class="composition-builtin-select" data-action="agent-preset.new-task-default"
      :data-target="d.id" :aria-pressed="selected"
      :aria-label="t('persona.set_name_as_the_new', { name })" @click="onDefault">
      <span class="composition-builtin-heading">
        <strong>{{ name }}</strong>
        <span class="composition-builtin-badge">{{ t(selected ? "persona.new_task_default" : "common.built_in") }}</span>
        <code :title="d.id">{{ d.id.slice("builtin:".length) }}</code>
      </span>
      <span class="composition-builtin-description">{{ t(d.description) }}</span>
    </button>
    <footer class="composition-builtin-footer">
      <button type="button" data-action="agent-preset.view" :data-target="d.id"
        :aria-label="t('persona.view_name', { name })" @click="onSelect">
        {{ t("persona.mode_details") }}
      </button>
      <button type="button" data-action="agent-preset.usage" :data-target="d.id" :aria-expanded="usage"
        :aria-controls="helpId" :aria-label="t('persona.how_to_use_name', { name })"
        @click="usage = !usage">{{ t("persona.how_to_use") }}</button>
      <button type="button" class="composition-builtin-copy" data-action="agent-preset.copy" :data-target="d.id"
        :aria-label="t('persona.duplicate_name', { name })" :title="t('persona.duplicate_as_custom_preset')"
        @click="onCopy">
        <StudioIcon name="copy" />
      </button>
    </footer>
    <p class="composition-builtin-usage" :id="helpId" :hidden="!usage">
      {{ t(d.id === "builtin:general"
        ? "persona.everyday_partner_is_the_initial"
        : "persona.choose_lightweight_partner_in_a") }}
    </p>
  </article>
</template>
