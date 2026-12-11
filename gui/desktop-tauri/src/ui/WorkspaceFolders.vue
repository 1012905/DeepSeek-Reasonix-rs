<script setup lang="ts">
import { onMounted, ref } from "vue";
import { t } from "../i18n";
import { reason } from "../i18n/kernel";
import type { AgentPort, WorkspaceRoots } from "../port/port";

const props = defineProps<{
  port: AgentPort;
  onChanged: () => void;
}>();

const roots = ref<WorkspaceRoots | null>(null);
const draft = ref("");
const busy = ref(false);
const error = ref("");
const loadFailed = ref(false);
const attempt = ref(0);

const load = async () => {
  loadFailed.value = false;
  try {
    roots.value = await props.port.workspaceRoots();
  } catch {
    loadFailed.value = true;
  }
};

onMounted(load);

const change = async (apply: () => Promise<WorkspaceRoots>): Promise<boolean> => {
  busy.value = true;
  error.value = "";
  try {
    roots.value = await apply();
    props.onChanged();
    return true;
  } catch (e) {
    error.value = reason(e);
    return false;
  } finally {
    busy.value = false;
  }
};

const add = async (path: string) => {
  const dir = path.trim();
  if (dir && await change(() => props.port.addWorkspaceRoot(dir))) draft.value = "";
};

const pick = async () => {
  const dir = await props.port.pickFolder().catch(() => null);
  if (dir) draft.value = dir;
};

const retry = () => {
  attempt.value += 1;
  void load();
};
</script>

<template>
  <div class="sec" id="set-workspace-folders">
    <h3>{{ t("session.extra_folders_for_this_project") }}</h3>
    <div v-if="loadFailed" class="find" data-lvl="warn" role="status">
      <span class="t">{{ t("session.could_not_read_this_projects") }}</span>
      <button class="act" data-action="folders.retry" @click="retry">{{ t("common.retry") }}</button>
    </div>
    <template v-else-if="roots">
      <p class="note">{{ t("session.the_agent_can_only_modify") }}</p>
      <p class="note">{{ t("session.once_added_the_agent_can") }}</p>
      <p class="note">{{ t("session.allow_everything_only_decides_whether") }}</p>
      <div class="extra">
        <div class="sublb">{{ t("session.project_folders") }}</div>
        <div class="kv">
          <span class="k">{{ t("session.this_project") }}</span>
          <span class="v"><code>{{ roots.primary || "—" }}</code></span>
        </div>
        <div v-for="p in roots.extra" :key="p" class="prule">
          <code>{{ p }}</code>
          <button
            class="act ghost"
            data-action="folders.remove"
            :data-target="p"
            :disabled="busy"
            :aria-label="t('session.remove_folder_path', { path: p })"
            @click="void change(() => port.removeWorkspaceRoot(p))"
          >{{ t("common.remove") }}</button>
        </div>
        <div class="prule" data-add="">
          <input
            v-model="draft"
            data-action-keydown="folders.add"
            :aria-label="t('session.folder_path_to_add')"
            :placeholder="t('session.absolute_path_for_example_users')"
            @keydown.enter="void add(draft)"
          />
          <button class="act" data-action="folders.pick" :disabled="busy" @click="void pick()">{{ t("common.choose_a_folder") }}</button>
          <button class="act" data-action="folders.add" :disabled="busy || !draft.trim()" @click="void add(draft)">{{ t("common.add") }}</button>
        </div>
      </div>
      <p v-if="roots.extra.length > 0" class="note">{{ t("session.after_a_removal_panes_that") }}</p>
      <p v-if="(roots.pending ?? 0) > 0" class="note" role="status">{{ t("session.n_panes_are_still_running", { n: roots.pending ?? 0 }) }}</p>
      <div v-if="error" class="find" data-lvl="err" role="alert">
        <span class="why">{{ error }}</span>
      </div>
    </template>
  </div>
</template>
