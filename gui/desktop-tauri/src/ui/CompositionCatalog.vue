<script setup lang="ts">
import { ref } from "vue";
import type { AgentPresetCatalog, AgentPresetVersion } from "../port/composition";
import { t } from "../i18n";
import StudioIcon from "./StudioIcon.vue";
import BuiltinPresetCard from "./BuiltinPresetCard.vue";
import CompositionPickerSetting from "./CompositionPickerSetting.vue";
import { setNewTaskPreset, useNewTaskPreset } from "../state/newTaskPreset";

const props = defineProps<{
  catalog: AgentPresetCatalog;
  onSelect: (version: AgentPresetVersion) => void;
  onCreate: () => void;
  onCopy: (version: AgentPresetVersion) => void;
}>();

const preferred = useNewTaskPreset();
const error = ref("");

const SCOPES = ["builtin", "user", "project"] as const;

function scopeLabel(scope: (typeof SCOPES)[number]): string {
  return t(scope === "builtin" ? "common.built_in" : scope === "user" ? "persona.personal" : "persona.shared_with_project");
}

function itemsFor(scope: (typeof SCOPES)[number]): AgentPresetVersion[] {
  return props.catalog.presets.filter((v) => v.definition.id.startsWith(`${scope}:`));
}

function nameOf(v: AgentPresetVersion): string {
  return v.definition.id.startsWith("builtin:") ? t(v.definition.name) : v.definition.name;
}
</script>

<template>
  <div class="composition-catalog">
    <header class="composition-list-heading">
      <h2>{{ t("persona.agent_presets") }}</h2>
      <button class="btn" data-primary="" data-action="agent-preset.create" @click="onCreate">
        <StudioIcon name="plus" />{{ t("persona.new_preset") }}
      </button>
      <p>{{ t("persona.presets_define_which_capabilities_are") }}</p>
    </header>
    <CompositionPickerSetting />
    <p class="composition-default-note">{{ t("persona.click_a_card_to_set") }}</p>
    <p v-if="error" class="find" role="alert">{{ error }}</p>
    <template v-for="scope in SCOPES" :key="scope">
      <section v-if="itemsFor(scope).length > 0" class="composition-list-group" :aria-label="scopeLabel(scope)">
        <h3>{{ scopeLabel(scope) }}</h3>
        <div v-if="scope === 'builtin'" class="composition-builtin-grid">
          <BuiltinPresetCard v-for="v in itemsFor(scope)" :key="v.definition.id" :version="v"
            :selected="preferred === v.definition.id"
            :on-default="() => { error = setNewTaskPreset(v.definition.id) ? '' : t('persona.could_not_save_the_new'); }"
            :on-select="() => onSelect(v)" :on-copy="() => onCopy(v)" />
        </div>
        <template v-else>
          <article v-for="v in itemsFor(scope)" :key="v.definition.id" class="composition-row">
            <button class="composition-row-main" data-action="agent-preset.view" :data-target="v.definition.id"
              :aria-label="t(v.definition.id.startsWith('builtin:') ? 'persona.view_name' : 'persona.edit_name', { name: nameOf(v) })"
              @click="onSelect(v)">
              <span class="composition-row-icon">
                <StudioIcon :name="v.definition.id === 'builtin:minimal' ? 'code' : 'layers'" />
              </span>
              <span class="composition-row-copy">
                <strong>
                  {{ nameOf(v) }}
                  <small v-if="v.definition.id === 'builtin:general'">{{ t("common.default") }}</small>
                  <small v-if="preferred === v.definition.id">{{ t("persona.new_task_default") }}</small>
                </strong>
                <span>{{ v.definition.id.startsWith("builtin:") ? t(v.definition.description) : v.definition.description }}</span>
              </span>
              <StudioIcon name="chevron" />
            </button>
            <button v-if="scope === 'user'" class="act" data-action="agent-preset.new-task-default"
              :data-target="v.definition.id" :aria-pressed="preferred === v.definition.id"
              :aria-label="t('persona.set_name_as_the_new', { name: nameOf(v) })"
              :disabled="preferred === v.definition.id"
              @click="() => { error = setNewTaskPreset(v.definition.id) ? '' : t('persona.could_not_save_the_new'); }">
              {{ t(preferred === v.definition.id ? "persona.new_task_default" : "common.make_default") }}
            </button>
            <button class="act" data-action="agent-preset.copy" :data-target="v.definition.id"
              :aria-label="t('persona.duplicate_name', { name: nameOf(v) })" @click="onCopy(v)">
              {{ t("common.copy") }}
            </button>
          </article>
        </template>
      </section>
    </template>
    <details class="composition-how">
      <summary>{{ t("persona.how_to_use") }}</summary>
      <p>{{ t("persona.choose_an_agent_mode_above") }}</p>
    </details>
  </div>
</template>
