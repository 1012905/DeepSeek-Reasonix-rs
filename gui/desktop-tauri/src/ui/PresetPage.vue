<script setup lang="ts">
import { computed, nextTick, ref, useId, watch } from "vue";
import { Teleport } from "vue";
import type { AgentPort } from "../port/port";
import type { AgentComposition, AgentPresetCatalog, AgentPresetVersion } from "../port/composition";
import { t } from "../i18n";
import { reason, say } from "../i18n/kernel";
import CompositionEditor from "./CompositionEditor.vue";
import PresetActions from "./PresetActions.vue";
import StudioIcon from "./StudioIcon.vue";
import { useSettingsLeaveGuard } from "./SettingsLeave";
import { useModalFocus } from "./useModalFocus";
import { presetChanges, samePreset, cloneComposition } from "./presetDraft";

export interface PresetEntry {
  definition: AgentComposition;
  version: AgentPresetVersion | null;
  source: string;
  diagnostics?: AgentPresetCatalog["diagnostics"];
}

const props = defineProps<{
  entry: PresetEntry;
  catalog: AgentPresetCatalog;
  port: AgentPort;
  onClose: () => void;
  onSaved: (version: AgentPresetVersion) => void;
  onDeleted: () => void;
  onCopy: (definition: AgentComposition) => void;
  onPersona: () => void;
}>();

const draft = ref<AgentComposition>(cloneComposition(props.entry.definition));
const busy = ref(false);
const error = ref("");
const valid = ref(true);
const titleId = useId();
const root = ref<HTMLFormElement | null>(null);
const confirmLeave = ref<null | { leave: () => void }>(null);
const confirmSheet = ref<HTMLElement | null>(null);
const confirmTitleId = useId();
const keep = ref<HTMLButtonElement | null>(null);

useModalFocus(confirmSheet, () => !!confirmLeave.value);

// The way out takes the focus, not the destructive half: Enter is a reflex, and
// this dialog exists to ask before a draft is lost.
watch(confirmLeave, (next) => {
  if (next) void nextTick(() => keep.value?.focus());
});

const immutable = computed(() => draft.value.id.startsWith("builtin:"));
const changed = computed(() => !samePreset(draft.value, props.entry.definition));
const dirty = computed(() => !immutable.value && (changed.value || !valid.value));

const title = computed(() => t(immutable.value ? "persona.preset_details" : props.entry.version ? "persona.edit_preset" : "persona.new_preset"));
const canSave = computed(() => !immutable.value && !busy.value && valid.value && !!draft.value.name.trim() &&
  /^(user|project):[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}$/.test(draft.value.id) && (!props.entry.version || changed.value));

const changes = computed(() => presetChanges(draft.value, props.entry.definition));

useSettingsLeaveGuard((leave) => {
  if (busy.value) return;
  if (!dirty.value) { leave(); return; }
  confirmLeave.value = { leave };
});

watch(dirty, (d) => {
  if (!d) return;
  const beforeUnload = (event: BeforeUnloadEvent) => {
    event.preventDefault();
    event.returnValue = "";
  };
  window.addEventListener("beforeunload", beforeUnload);
  return () => window.removeEventListener("beforeunload", beforeUnload);
}, { immediate: true });

nextTick(() => {
  (root.value?.querySelector<HTMLElement>("input:not(:disabled)") ?? root.value?.querySelector<HTMLElement>("button"))?.focus();
  root.value?.closest(".prefs-main")?.scrollTo?.({ top: 0 });
});

async function run(work: () => Promise<void>) {
  busy.value = true;
  error.value = "";
  try { await work(); } catch (e) { error.value = reason(e); } finally { busy.value = false; }
}

function requestLeave(proceed: () => void) {
  if (busy.value) return;
  if (!dirty.value) { proceed(); return; }
  confirmLeave.value = { leave: proceed };
}

function keepEditing() {
  confirmLeave.value = null;
}

async function save() {
  if (!canSave.value) return;
  await run(async () => props.onSaved(await props.port.saveAgentPreset(draft.value, props.entry.version?.revision ?? "")));
}
</script>

<template>
  <form ref="root" class="preset-page" :aria-labelledby="titleId" data-action-submit="agent-preset.save"
    @submit.prevent="save"
    @keydown.escape.prevent.stop="requestLeave(onClose)">
    <header class="preset-page-heading">
      <button type="button" class="preset-back" data-action="agent-preset.leave" :disabled="busy"
        @click="requestLeave(onClose)">
        <StudioIcon name="chevron" />{{ t("persona.back_to_presets") }}
      </button>
      <h2 :id="titleId">{{ title }}</h2>
      <p>{{ immutable || entry.version ? entry.source : t("persona.based_on_name", { name: entry.source }) }}</p>
      <small v-if="entry.version" class="preset-revision">
        {{ t("persona.preset_version") }}: {{ entry.version.revision.slice(0, 12) }}
      </small>
    </header>
    <div class="preset-page-content">
      <p v-if="immutable" class="ds">{{ t("persona.built_in_presets_are_read") }}</p>
      <CompositionEditor :draft="draft" :modules="catalog.modules" :disabled="busy || immutable" :creating="!entry.version"
        @validity-change="valid = $event"
        @change="(next) => { draft = next; error = ''; }" />
      <PresetActions v-if="entry.version && !changed && valid" :port="port" :version="entry.version" :busy="busy" :run="run"
        :on-deleted="onDeleted" :on-persona="onPersona" />
      <p v-for="(d, i) in entry.diagnostics" :key="i" class="ds">
        {{ say({ code: d.code, params: { module: d.module ?? "", detail: d.detail } }) }}
      </p>
      <p v-if="error" class="find" data-lvl="err" role="alert">{{ error }}</p>
    </div>
    <footer class="preset-page-footer">
      <p>{{ t("persona.available_to_new_conversations_after") }}</p>
      <div>
        <button type="button" class="btn" data-action="agent-preset.leave" :disabled="busy"
          @click="requestLeave(onClose)">
          {{ t(immutable ? "common.back" : "common.cancel") }}
        </button>
        <button v-if="immutable" type="button" class="btn" data-primary="" data-action="agent-preset.copy"
          :disabled="busy" @click="onCopy(draft)">
          {{ t("persona.duplicate_as_custom_preset") }}
        </button>
        <button v-else type="submit" class="btn" data-primary="" data-action="agent-preset.save" :disabled="!canSave">
          {{ t(busy ? "common.saving" : "persona.save_preset") }}
        </button>
      </div>
    </footer>
  </form>

  <Teleport v-if="confirmLeave" to="body">
    <div class="preset-confirm-veil">
      <div ref="confirmSheet" class="preset-confirm" role="alertdialog" aria-modal="true"
        :aria-labelledby="confirmTitleId" tabindex="-1">
        <header>
          <h3 :id="confirmTitleId">{{ t("persona.discard_unsaved_changes") }}</h3>
          <button type="button" class="pc-x" data-action="agent-preset.leave-cancel"
            :aria-label="t('common.close')" :title="t('common.close')" @click="keepEditing">
            <StudioIcon name="close" />
          </button>
        </header>
        <div class="pc-body">
          <p>{{ t("common.they_will_be_lost_if") }}</p>
          <div v-if="changes.length > 0" class="pc-chips">
            <span v-for="c in changes" :key="c">{{ c }}</span>
          </div>
        </div>
        <div class="preset-confirm-actions">
          <button class="btn" data-danger="" data-action="agent-preset.leave-discard"
            @click="() => { const l = confirmLeave?.leave; confirmLeave = null; l?.(); }">
            {{ t("persona.discard_changes") }}
          </button>
          <button ref="keep" class="btn" data-primary="" data-action="agent-preset.leave-cancel" @click="keepEditing">
            {{ t("persona.keep_editing") }}
          </button>
        </div>
      </div>
    </div>
  </Teleport>
</template>
