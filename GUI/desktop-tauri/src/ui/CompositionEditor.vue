<script setup lang="ts">
import { ref, useId, watch } from "vue";
import { t } from "../i18n";
import type { AgentComposition, AgentPresetCatalog, CompositionKind } from "../port/composition";
import { COMPOSITION_KINDS } from "../port/composition";
import Switch from "./Switch.vue";
import StudioIcon from "./StudioIcon.vue";
import ModuleEditor from "./ModuleEditor.vue";

const props = defineProps<{
  draft: AgentComposition;
  modules: AgentPresetCatalog["modules"];
  disabled: boolean;
  creating?: boolean;
}>();

const emit = defineEmits<{
  change: [d: AgentComposition];
  validityChange: [valid: boolean];
}>();

const valid = ref<Record<string, boolean>>({});
const helpId = useId();

watch(valid, (v) => emit("validityChange", Object.values(v).every(Boolean)), { deep: true });

const updatePersona = (patch: Partial<AgentComposition["persona"]>) =>
  emit("change", { ...props.draft, persona: { ...props.draft.persona, ...patch } });
</script>

<template>
  <div class="composition-editor">
    <label class="pers-field">
      <span class="lb">{{ t("persona.preset_name") }}</span>
      <input class="in" :aria-label="t('persona.preset_name')" data-action-change="agent-preset.name"
        :disabled="disabled"
        :value="draft.id.startsWith('builtin:') ? t(draft.name) : draft.name"
        @input="$emit('change', { ...draft, name: ($event.target as HTMLInputElement).value })" />
    </label>
    <label class="pers-field">
      <span class="lb">{{ t("persona.purpose") }}</span>
      <input class="in" data-action-change="agent-preset.description" :disabled="disabled"
        :value="draft.id.startsWith('builtin:') ? t(draft.description) : draft.description"
        @input="$emit('change', { ...draft, description: ($event.target as HTMLInputElement).value })" />
    </label>
    <label class="pers-field">
      <span class="lb">{{ t("persona.persona_and_instructions") }}</span>
      <span class="ds" :id="`${helpId}-persona`">{{ t("persona.describe_the_role_approach_and") }}</span>
      <textarea :aria-label="t('persona.persona_and_instructions')" :aria-describedby="`${helpId}-persona`"
        data-action-change="persona.prefix" :rows="5" :maxlength="32768" :disabled="disabled"
        :value="draft.persona.prefix"
        @input="updatePersona({ prefix: ($event.target as HTMLTextAreaElement).value })" />
    </label>
    <label class="pers-field">
      <span class="lb">{{ t("persona.additional_instructions") }}</span>
      <span class="ds" :id="`${helpId}-suffix`">{{ t("persona.placed_after_the_built_in") }}</span>
      <textarea :aria-label="t('persona.additional_instructions')" :aria-describedby="`${helpId}-suffix`"
        data-action-change="persona.suffix" :rows="5" :maxlength="32768" :disabled="disabled"
        :value="draft.persona.suffix"
        @input="updatePersona({ suffix: ($event.target as HTMLTextAreaElement).value })" />
    </label>
    <div class="lrow">
      <span class="tx">
        <span class="lb">{{ t("persona.do_not_inject_optional_runtime") }}</span>
        <span class="ds">{{ t("persona.when_on_the_probed_environment") }}</span>
      </span>
      <Switch data-action="persona.runtime-context" :label="t('persona.do_not_inject_optional_runtime')"
        :on="!draft.persona.include_runtime_context" :busy="disabled"
        :on-click="() => updatePersona({ include_runtime_context: !draft.persona.include_runtime_context })" />
    </div>
    <div class="composition-capabilities">
      <h3>{{ t("persona.capabilities") }}</h3>
      <p class="ds">{{ t("persona.inherit_current_tools_skills_and") }}</p>
      <details>
        <summary>
          <StudioIcon name="settings" />
          {{ t("common.tool") }}
          <span>{{ t(draft.tools.mode === "inherit" ? "persona.inherit_current_configuration" : "persona.selected_modules_only") }}</span>
          <StudioIcon name="chevron" />
        </summary>
        <ModuleEditor kind="tools" :choices="modules?.tools ?? []" :value="draft.tools" :disabled="disabled"
          @validity-change="(ok: boolean) => { valid = { ...valid, tools: ok }; }"
          @change="(v) => $emit('change', { ...draft, tools: v })" />
      </details>
      <details>
        <summary>
          <StudioIcon name="layers" />
          {{ t("persona.skills_and_extensions") }}
          <span>{{ t(COMPOSITION_KINDS.filter(k => k !== 'tools').every(k => (draft as any)[k].mode === 'inherit') ? "persona.inherit_current_configuration" : "common.custom") }}</span>
          <StudioIcon name="chevron" />
        </summary>
        <ModuleEditor v-for="kind in COMPOSITION_KINDS.filter(k => k !== 'tools')" :key="kind"
          :kind="(kind as CompositionKind)" :choices="(modules as any)?.[kind] ?? []"
          :value="(draft as any)[kind]" :disabled="disabled"
          @validity-change="(ok: boolean) => { valid = { ...valid, [kind]: ok }; }"
          @change="(v: any) => $emit('change', { ...draft, [kind]: v })" />
      </details>
    </div>
    <label class="pers-field">
      <span class="lb">{{ t("persona.storage_scope") }}</span>
      <select :aria-label="t('persona.storage_scope')" :aria-describedby="`${helpId}-scope`"
        :disabled="disabled || !creating" data-action-change="agent-preset.scope"
        :value="draft.id.split(':')[0]"
        @change="$emit('change', { ...draft, id: `${($event.target as HTMLSelectElement).value}:${draft.id.split(':')[1]}` })">
        <option v-if="draft.id.startsWith('builtin:')" value="builtin">{{ t("common.built_in") }}</option>
        <option value="user">{{ t("persona.personal") }}</option>
        <option value="project">{{ t("persona.shared_with_project") }}</option>
      </select>
      <span class="ds" :id="`${helpId}-scope`">{{ t("persona.personal_saved_on_this_machine") }}</span>
    </label>
    <label class="pers-field">
      <span class="lb">{{ t("persona.preset_id") }}</span>
      <input class="in" :aria-label="t('persona.preset_id')" :aria-describedby="`${helpId}-id`"
        :disabled="disabled || !creating" data-action-change="agent-preset.id"
        :value="draft.id.split(':')[1]"
        @input="$emit('change', { ...draft, id: `${draft.id.split(':')[0]}:${($event.target as HTMLInputElement).value}` })" />
      <span class="ds" :id="`${helpId}-id`">{{ t("persona.generated_automatically_to_save_and") }}</span>
    </label>
  </div>
</template>
