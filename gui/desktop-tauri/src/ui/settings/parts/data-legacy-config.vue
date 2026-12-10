<script setup lang="ts">
import { ref, watch } from "vue";
import { t } from "../../../i18n";
import { reason } from "../../../i18n/kernel";
import type { AgentPort } from "../../../port/port";
import type { HubPort } from "../../../port/hub";
import type { ConfigImportPlan, ConfigImportResult } from "../../../port/config_import";

const CATEGORY_LABEL: Record<string, string> = {
  config: "data.category_config",
  credentials: "data.category_credentials",
  sessions: "data.category_sessions",
  mcp: "data.category_mcp",
  preferences: "data.category_preferences",
};

const props = defineProps<{ port: AgentPort; hub?: HubPort }>();

const sources = ref<string[]>([]);
const reading = ref(false);
const planning = ref("");
const plan = ref<ConfigImportPlan | null>(null);
const running = ref("");
const result = ref<ConfigImportResult | null>(null);
const error = ref("");
const typed = ref("");
const typing = ref(false);

function read(): void {
  reading.value = true;
  error.value = "";
  plan.value = null;
  result.value = null;
  props.port
    .configImportSources()
    .then((found) => { sources.value = (found.sources ?? []).map((one) => one.path); })
    .catch((e: unknown) => { error.value = reason(e); })
    .finally(() => { reading.value = false; });
}

async function check(source: string): Promise<void> {
  planning.value = source;
  error.value = "";
  result.value = null;
  try {
    plan.value = await props.port.configImportPlan(source);
  } catch (e) {
    error.value = reason(e);
  } finally {
    planning.value = "";
  }
}

async function run(source: string): Promise<void> {
  running.value = source;
  error.value = "";
  try {
    result.value = await props.port.runConfigImport(source);
  } catch (e) {
    error.value = reason(e);
  } finally {
    running.value = "";
  }
}

// A folder this machine did not detect is still one the person can name.
function add(source: string): void {
  const path = source.trim();
  if (!path) return;
  if (!sources.value.includes(path)) sources.value = [...sources.value, path];
  typing.value = false;
  typed.value = "";
  void check(path);
}

// null is a window that has no folder picker at all; "" is one the person closed.
async function pick(): Promise<void> {
  error.value = "";
  if (!props.hub) { typing.value = true; return; }
  const source = await props.hub.pickFolder().catch(() => null);
  if (source === null) { typing.value = true; return; }
  if (source) add(source);
}

const planned = (source: string) => (plan.value?.source === source ? plan.value.categories : []);
const outcome = (source: string) => (result.value?.source === source ? result.value : null);

watch(() => props.port, read, { immediate: true });
</script>

<template>
  <section class="grp">
    <h3 class="lbl">{{ t("data.import_configuration_from_an_older") }}</h3>
    <div class="item">
      <div class="l">
        <span class="hint">{{ t("data.import_configuration_from_an_older_hint") }}</span>
        <span v-if="reading" class="ready">{{ t("data.checking") }}</span>
        <span v-else-if="sources.length === 0" class="ready">{{ t("data.no_older_installation_was_found") }}</span>
        <span v-if="error" class="held" role="alert">{{ error }}</span>
      </div>
    </div>
    <div v-for="source in sources" :key="source" class="item">
      <div class="l">
        <b>{{ source }}</b>
        <template v-if="plan?.source === source">
          <span v-if="planned(source).length === 0" class="ready">{{ t("data.nothing_would_be_imported_from_this") }}</span>
          <span v-for="one in planned(source)" :key="one.category" class="ready">
            {{ t(CATEGORY_LABEL[one.category] ?? "data.category_config") }} — {{ t("data.n_entries", { n: one.entries }) }}
          </span>
        </template>
        <span v-if="outcome(source)" class="ready">
          {{ t("data.imported_n_skipped_m_failed_k", { n: outcome(source)?.imported ?? 0, m: outcome(source)?.skipped ?? 0, k: outcome(source)?.failed ?? 0 }) }}
        </span>
      </div>
      <button type="button" class="btn" data-action="config-import.plan" :data-value="source" :disabled="planning === source || running === source" @click="check(source)">
        {{ t(planning === source ? "data.checking" : "data.check_what_would_be_imported") }}
      </button>
      <button type="button" class="btn" data-action="config-import.run" :data-value="source" :disabled="running === source || planning === source" @click="run(source)">
        {{ t(running === source ? "common.importing" : "data.import_this_configuration") }}
      </button>
    </div>
    <div class="item">
      <div class="l">
        <span class="hint">{{ t("data.choose_the_older_data_folder") }}</span>
      </div>
      <button type="button" class="btn" data-action="config-import.pick" :disabled="reading" @click="pick">
        {{ t("data.choose_older_data_folder") }}
      </button>
    </div>
    <form v-if="typing" class="item" data-action="config-import.path" @submit.prevent="add(typed)">
      <div class="l">
        <span class="hint">{{ t("data.the_folder_panel_could_not") }}</span>
        <input
          :value="typed"
          :spellcheck="false"
          dir="ltr"
          placeholder="/home/you/.reasonix"
          :aria-label="t('data.older_data_folder_path')"
          data-action="config-import.path"
          @input="typed = ($event.target as HTMLInputElement).value"
        />
      </div>
      <button type="submit" class="btn" data-action="config-import.path" :disabled="!typed.trim()">
        {{ t("data.check_what_would_be_imported") }}
      </button>
    </form>
  </section>
</template>
