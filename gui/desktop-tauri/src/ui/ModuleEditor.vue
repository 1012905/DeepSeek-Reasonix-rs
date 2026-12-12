<script setup lang="ts">
import { ref } from "vue";
import { t } from "../i18n";
import type { CompositionChoice, CompositionKind, CompositionModule, CompositionSelection } from "../port/composition";
import CompositionModulePicker from "./CompositionModulePicker.vue";
import { KIND_LABELS } from "./presetDraft";

const props = defineProps<{
  kind: CompositionKind;
  choices: CompositionChoice[];
  value: CompositionSelection;
  disabled: boolean;
}>();

const emit = defineEmits<{
  change: [value: CompositionSelection];
  validityChange: [valid: boolean];
}>();

const jsonErrors = ref<Record<number, string>>({});
const rawParameters = ref<Record<number, string>>({});

function validate(errors: Record<number, string>) {
  jsonErrors.value = errors;
  emit("validityChange", Object.values(errors).every((v) => !v));
}

function changeMembers(members: CompositionModule[]) {
  const remap = <T>(source: Record<number, T>): Record<number, T> =>
    Object.fromEntries(
      members.flatMap((member, index) => {
        const old = props.value.members.indexOf(member);
        return old in source ? [[index, source[old]]] : [];
      }),
    );
  validate(remap(jsonErrors.value));
  rawParameters.value = remap(rawParameters.value);
  emit("change", { ...props.value, members });
}

function onModeChange(mode: string) {
  validate({});
  rawParameters.value = {};
  emit("change", { mode: mode as "inherit" | "select", members: [] });
}

function onParameterInput(index: number, raw: string) {
  rawParameters.value = { ...rawParameters.value, [index]: raw };
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) throw new Error("object required");
    validate({ ...jsonErrors.value, [index]: "" });
    emit("change", {
      ...props.value,
      members: props.value.members.map((m, i) => i === index ? { ...m, parameters: parsed as Record<string, unknown> } : m),
    });
  } catch {
    validate({ ...jsonErrors.value, [index]: t("persona.parameters_must_be_a_valid") });
  }
}
</script>

<template>
  <fieldset class="composition-modules" :disabled="disabled">
    <legend>{{ t(KIND_LABELS[kind]) }}</legend>
    <p v-if="kind === 'hooks'" class="ds">{{ t("persona.safety_hooks_and_permission_rules") }}</p>
    <div class="composition-module-controls">
      <select :aria-label="`${t(KIND_LABELS[kind])} ${t('persona.selection_mode')}`"
        data-action-change="agent-preset.module-mode" :data-target="kind" :value="value.mode"
        @change="onModeChange(($event.target as HTMLSelectElement).value)">
        <option value="inherit">{{ t("persona.follow_current_configuration_including_resources") }}</option>
        <option value="select">{{ t("persona.use_selected_modules_only_empty") }}</option>
      </select>
      <CompositionModulePicker v-if="value.mode === 'select'" :kind="kind" :label="t(KIND_LABELS[kind])"
        :choices="choices" :members="value.members" :disabled="disabled" @change="changeMembers" />
    </div>
    <template v-if="value.mode === 'select'">
      <div v-for="(module, index) in value.members" :key="index" class="composition-module">
        <div class="composition-toolbar">
          <input class="in" :aria-label="`${t(KIND_LABELS[kind])} ID ${index + 1}`"
            data-action-change="agent-preset.module-id" :data-target="kind" :value="module.id"
            @input="$emit('change', { ...value, members: value.members.map((m, i) => i === index ? { ...m, id: ($event.target as HTMLInputElement).value } : m) })" />
          <button type="button" class="act" data-action="agent-preset.module-remove" :data-target="kind"
            @click="changeMembers(value.members.filter((_, i) => i !== index))">{{ t("common.remove") }}</button>
        </div>
        <label v-if="kind === 'mcp' || kind === 'extensions'" class="pers-field">
          <span class="ds">{{ t("persona.per_composition_parameters_json_use") }}</span>
          <textarea :aria-label="`${t(KIND_LABELS[kind])} ${t('persona.parameters')} ${index + 1}`"
            data-action-change="agent-preset.module-parameters" :data-target="kind" :rows="3"
            :value="rawParameters[index] ?? JSON.stringify(module.parameters ?? {}, null, 2)"
            @input="onParameterInput(index, ($event.target as HTMLTextAreaElement).value)" />
          <span v-if="jsonErrors[index]" role="alert">{{ jsonErrors[index] }}</span>
        </label>
      </div>
      <details class="composition-manual">
        <summary>{{ t("persona.advanced_enter_a_module_id") }}</summary>
        <p class="ds">{{ t("persona.use_only_for_modules_not") }}</p>
        <button type="button" class="act" data-action="agent-preset.module-add" :data-target="kind"
          @click="$emit('change', { ...value, members: [...value.members, { id: '' }] })">
          {{ t("persona.add_blank_id") }}
        </button>
      </details>
    </template>
  </fieldset>
</template>
