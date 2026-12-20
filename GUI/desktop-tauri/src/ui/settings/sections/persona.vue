<script setup lang="ts">
import { computed, ref, watch } from "vue";
import type { SettingsProps } from "../../SettingsProps";
import type { AgentComposition, AgentPresetCatalog, AgentPresetVersion } from "../../../port/composition";
import { builtinCompositions } from "../../../port/composition";
import { t } from "../../../i18n";
import { reason } from "../../../i18n/kernel";
import SectionCard from "../../SectionCard.vue";
import { ApplyNote } from "../../Group.vue";
import CompositionPickerSetting from "../../CompositionPickerSetting.vue";
import Persona from "../../Persona.vue";
import CompositionCatalog from "../../CompositionCatalog.vue";
import PresetPage, { type PresetEntry } from "../../PresetPage.vue";
import PresetPersonaPage from "../../PresetPersonaPage.vue";
import { drawsHere } from "./nesting";
import { newPreset } from "../../presetDraft";

type EditorTarget = { kind: "preset"; entry: PresetEntry } | { kind: "persona" };
type Editor = EditorTarget & { key: number };

const props = defineProps<{ settingsProps: SettingsProps }>();
const drawn = drawsHere("persona");
const port = computed(() => props.settingsProps.port);

const catalog = ref<AgentPresetCatalog | null>(null);
const loadError = ref("");
const actionError = ref("");
const note = ref("");
const busy = ref(false);
const editor = ref<Editor | null>(null);
const epoch = ref(0);

async function load() {
  if (!drawn) return;
  loadError.value = "";
  try {
    const [next] = await Promise.all([port.value.agentPresets()]);
    catalog.value = next;
  } catch (e) {
    loadError.value = reason(e);
    catalog.value = null;
  }
}

watch(port, () => { catalog.value = null; void load(); }, { immediate: true });

function open(entry: EditorTarget) {
  editor.value = { ...entry, key: ++epoch.value };
  actionError.value = "";
  note.value = "";
}

function close() {
  editor.value = null;
}

function copy(base: AgentComposition, duplicate: boolean) {
  if (!catalog.value) return;
  open({
    kind: "preset",
    entry: {
      definition: newPreset(base, catalog.value, duplicate),
      version: null,
      source: base.id.startsWith("builtin:") ? t(base.name) : base.name,
    },
  });
}

function savedPreset(version: AgentPresetVersion) {
  catalog.value = catalog.value
    ? { ...catalog.value, presets: [...catalog.value.presets.filter((v) => v.definition.id !== version.definition.id), version] }
    : null;
  note.value = t("persona.saved_new_conversations_use_the");
  close();
}

function deletedPreset() {
  if (!editor.value || editor.value.kind !== "preset") return;
  const id = editor.value.entry.definition.id;
  catalog.value = catalog.value
    ? { ...catalog.value, presets: catalog.value.presets.filter((v) => v.definition.id !== id) }
    : null;
  note.value = t("persona.preset_deleted_existing_conversations_keep");
  close();
}

const PRESET_IMPORT_MB = 4;

const onImport = async (e: Event) => {
  const input = e.target as HTMLInputElement;
  const file = input.files?.[0];
  input.value = "";
  if (!file || !catalog.value) return;
  actionError.value = "";
  note.value = "";
  try {
    // ext.this_file_is_too_large is the viewer's message: it names a folder to
    // go read the file in, which a preset chosen in this dialog does not have.
    // The cap is the only thing here that tells the reader what to do next.
    if (file.size > PRESET_IMPORT_MB * 1024 * 1024) throw new Error(t("persona.the_preset_file_is_too", { limit: PRESET_IMPORT_MB }));
    const imported = await port.value.importAgentPreset(JSON.parse(await file.text()));
    open({
      kind: "preset",
      entry: {
        definition: newPreset(imported.definition, catalog.value, true),
        version: null,
        source: t("persona.imported_preset"),
        diagnostics: imported.diagnostics,
      },
    });
  } catch (err) {
    actionError.value = reason(err);
  }
};

const diagnostics = computed(() => catalog.value?.diagnostics ?? []);
const loading = computed(() => catalog.value === null && !loadError.value);
</script>

<template>
  <SectionCard v-if="drawn" :title="t('settings.persona_and_presets')">
    <section id="set-agent-presets" data-setting="agent-presets" class="grp preset-workspace"
      :data-editor="editor ? '' : undefined">

      <template v-if="editor?.kind === 'persona'">
        <PresetPersonaPage :key="editor.key" :port="port" :on-close="close" />
      </template>

      <template v-else-if="editor?.kind === 'preset' && catalog">
        <PresetPage :key="editor.key" :entry="editor.entry" :catalog="catalog" :port="port"
          :on-close="close" :on-saved="savedPreset" :on-deleted="deletedPreset"
          :on-copy="(d) => copy(d, true)" :on-persona="() => open({ kind: 'persona' })" />
      </template>

      <template v-else>
        <div v-if="loadError" class="why" role="alert">
          <p>{{ t("persona.agent_presets_unavailable") }}</p>
          <p>{{ loadError }}</p>
          <button class="act" type="button" data-action="agent-preset.reload" @click="load">{{ t("common.retry") }}</button>
        </div>
        <div v-else-if="loading" class="grp-hd">
          <CompositionPickerSetting />
          <div class="empty"><p>{{ t("persona.loading_presets") }}</p>
            <button class="act" data-action="agent-preset.reload" @click="load">{{ t("common.reload") }}</button>
          </div>
        </div>
        <div v-else class="preset-list">
          <CompositionCatalog v-if="catalog" :catalog="catalog"
            :on-create="() => copy(builtinCompositions()[0], false)"
            :on-copy="(v) => copy(v.definition, true)"
            :on-select="(v) => open({ kind: 'preset', entry: { definition: v.definition, version: v,
              source: v.definition.id.startsWith('builtin:') ? t(v.definition.name) : v.definition.name } })" />

          <div class="composition-toolbar">
            <label class="act preset-import">
              {{ t("persona.import_a_preset_file_preview") }}
              <input type="file" accept="application/json,.json" :aria-label="t('persona.import_a_preset_file_preview')"
                data-action-change="agent-preset.import" @change="onImport" />
            </label>
            <button class="act" type="button" data-action="agent-preset.reload" :disabled="busy" @click="load">
              {{ t("common.reload") }}
            </button>
          </div>

          <p v-for="(d, i) in diagnostics" :key="i" class="ds">{{ `${d.module ?? ""}: ${d.detail}` }}</p>
          <p v-if="note" class="find" role="status">{{ note }}</p>
          <p v-if="actionError" class="find" data-lvl="err" role="alert">{{ actionError }}</p>
          <p class="ds">{{ t("persona.available_to_new_conversations_after") }}</p>
          <ApplyNote id="agent-presets" />
        </div>
      </template>
    </section>

    <Persona v-if="!editor" :port="settingsProps.port" :on-saved="settingsProps.onChanged" />
  </SectionCard>
</template>
