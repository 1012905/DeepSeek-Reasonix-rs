<script setup lang="ts">
import { onBeforeUnmount, ref, watch } from "vue";
import { t } from "../i18n";
import { host } from "../port/host";
import type { HubPort, OpenWithTarget } from "../port/hub";
import { openWithName, blockedInProject, blockedNote } from "./openwith_label";
import StudioIcon from "./StudioIcon.vue";

const LAST = "rx-open-with-last";

function readLast(): { id: string; name: string } | null {
  try {
    const got = JSON.parse(localStorage.getItem(LAST) ?? "null") as unknown;
    return got && typeof got === "object" && typeof (got as { id?: unknown }).id === "string" ? (got as { id: string; name: string }) : null;
  } catch {
    return null;
  }
}

function keepLast(target: OpenWithTarget) {
  try {
    localStorage.setItem(LAST, JSON.stringify({ id: target.id, name: openWithName(target) }));
  } catch {}
}

const iconOf = (id: string): "terminal" | "code" | "external" =>
  id === "terminal" ? "terminal" : ["vscode", "cursor", "idea"].includes(id) ? "code" : "external";

const revealWord = (platform: string) =>
  t(platform === "darwin" ? "workbench.reveal_in_finder" : platform === "windows" ? "workbench.reveal_in_file_explorer" : "workbench.show_in_file_manager");

const props = defineProps<{
  hub: Pick<HubPort, "openWith" | "openWithTargets">;
  root: string;
  platform?: string;
  onError: (e: unknown) => void;
}>();

const shell = host();
const open = ref(false);
const last = ref(readLast());
const targets = ref<OpenWithTarget[] | null>(null);
let alive = true;

watch(open, async (isOpen) => {
  if (!isOpen) return;
  alive = true;
  try {
    const list = await props.hub.openWithTargets();
    if (alive) targets.value = list.filter((x) => x.available || blockedInProject(x));
  } catch {
    if (alive) targets.value = [];
  }
});

onBeforeUnmount(() => { alive = false; });

const run = (target: OpenWithTarget) => {
  open.value = false;
  if (target.id !== "file-manager") {
    keepLast(target);
    last.value = readLast();
  }
  props.hub.openWith(props.root, target.id).catch(props.onError);
};

const programs = () => (targets.value ?? []).filter((x) => x.id !== "file-manager");
const fileManager = () => targets.value?.find((x) => x.id === "file-manager" && x.available);

const closeOnBlur = (e: FocusEvent) => {
  const el = (e.currentTarget as HTMLElement);
  if (!el.contains(e.relatedTarget as Node | null)) open.value = false;
};
</script>

<template>
  <div
    v-if="shell.revealsFiles() && root"
    class="openwith"
    data-action-keydown="layer.dismiss"
    @keydown.esc.stop="open = false"
    @blur.capture="closeOnBlur"
  >
    <button
      v-if="last"
      class="openwith-btn openwith-main"
      data-action="workspace.open-with"
      :data-target="root"
      :data-value="last.id"
      :aria-label="t('common.open_with_name', { name: last.name })"
      :title="t('common.open_with_name', { name: last.name })"
      @click="hub.openWith(root, last.id).catch(onError)"
    >
      <span class="openwith-tile" aria-hidden="true" :data-program="last.id">
        <StudioIcon :name="iconOf(last.id)" />
      </span>
    </button>
    <button
      class="openwith-btn"
      data-action="workbench.open-with-menu"
      aria-haspopup="menu"
      :aria-expanded="open"
      :aria-label="t('workbench.open_the_project_in_another')"
      :title="t('workbench.open_the_project_in_another')"
      @click="open = !open"
    >
      <StudioIcon v-if="!last" name="external" />
      <StudioIcon name="down" />
    </button>
    <div v-if="open" class="openwith-menu" role="menu" :aria-label="t('workbench.open_the_project_in_another')">
      <div class="openwith-head">{{ t("workbench.open_the_project_in_another") }}</div>
      <p v-if="targets && programs().length === 0" class="openwith-none">{{ t("workbench.no_supported_program_found") }}</p>
      <button
        v-for="target in programs()"
        :key="target.id"
        role="menuitem"
        data-action="workspace.open-with"
        :data-target="root"
        :data-value="target.id"
        :disabled="!target.available"
        :title="target.available ? undefined : blockedNote(target)"
        @click="run(target)"
      >
        <span class="openwith-tile" aria-hidden="true" :data-program="target.id">
          <StudioIcon :name="iconOf(target.id)" />
        </span>
        <span>{{ t("common.open_with_name", { name: openWithName(target) }) }}</span>
        <small v-if="!target.available">{{ t("common.inside_a_project_folder") }}</small>
      </button>
      <template v-if="fileManager()">
        <hr />
        <button role="menuitem" data-action="workspace.open-with" :data-target="root" :data-value="fileManager()!.id" @click="run(fileManager()!)">
          <StudioIcon name="folder" /><span>{{ revealWord(platform ?? '') }}</span>
        </button>
      </template>
      <div class="openwith-path" :title="root"><bdi dir="ltr">{{ root }}</bdi></div>
    </div>
  </div>
</template>
