<script setup lang="ts">
import { computed, onUnmounted, ref, useTemplateRef } from "vue";
import { t } from "../../i18n";
import { reason } from "../../i18n/kernel";
import { copyText } from "../CopyButton.vue";
import { grantedFilePath } from "../grantedfiles";
import { fileReference } from "../fileReference";
import type { DeliveredFile } from "../../port/workspace";
import type { ReplyActions } from "../cards/SayCard.vue";
import StudioIcon from "../StudioIcon.vue";
import TooltipButton from "../TooltipButton.vue";
import FileTypeIcon from "./FileTypeIcon.vue";
import DeliveryMenu, { type DeliveryAction } from "./DeliveryMenu.vue";

const props = defineProps<{
  file: DeliveredFile;
  reply?: ReplyActions;
  showLocation: boolean;
}>();

const menu = ref(false);
const trigger = useTemplateRef("trigger");
const feedback = ref<{ kind: "busy" | "success" | "error"; text: string } | undefined>(undefined);
let timer: ReturnType<typeof setTimeout> | undefined;
let live = true;
onUnmounted(() => { live = false; clearTimeout(timer); });

const path = computed(() => props.file.root ? `${props.file.root.replace(/[\\/]+$/, "")}/${props.file.path}` : props.file.path);
const href = computed(() => path.value.split("/").map(encodeURIComponent).join("/"));
const absolute = computed(() => props.file.root ? path.value : props.reply?.files?.title?.(href.value) || path.value);
const reference = computed(() => fileReference(path.value));
const name = computed(() => props.file.path.split("/").at(-1)!);
const dot = computed(() => name.value.lastIndexOf("."));
const stem = computed(() => dot.value > 0 ? name.value.slice(0, dot.value) : name.value);
const extension = computed(() => dot.value > 0 ? name.value.slice(dot.value) : "");
const current = computed(() => props.reply?.activeFile === (props.file.root ? grantedFilePath(props.file.root, props.file.path) : props.file.path));
const location = computed(() => path.value.includes("/") ? path.value.slice(0, path.value.lastIndexOf("/")) : props.file.root);
const description = computed(() => props.file.description?.trim() || extension.value.slice(1).toUpperCase() || t("common.files"));
const open = computed(() => props.reply?.files?.file?.(props.file) ?? props.reply?.files?.link(href.value));

const anchorEl = () => {
  const inst = trigger.value as { anchor?: { value: HTMLButtonElement | null } } | null;
  return inst?.anchor?.value ?? null;
};

async function run(action: () => void | Promise<void>, success: string) {
  if (feedback.value?.kind === "busy") return;
  clearTimeout(timer);
  feedback.value = { kind: "busy", text: t("common.working") };
  try {
    await action();
    if (!live) return;
    feedback.value = { kind: "success", text: success };
    timer = setTimeout(() => { if (live) feedback.value = undefined; }, 3000);
  } catch (error) {
    if (live) feedback.value = { kind: "error", text: reason(error) };
  }
}

const actions = computed<DeliveryAction[]>(() => {
  const list: DeliveryAction[] = [];
  if (props.reply?.onAddFile) {
    list.push({
      kind: "add", label: t("chat.add_to_chat"), icon: "plus", disabled: !reference.value,
      title: reference.value ? undefined : t("common.this_name_cannot_be_represented"),
      run: () => void run(() => props.reply!.onAddFile!(reference.value), t("chat.added_to_the_composer")),
    });
  }
  if (props.reply?.openDeliveredFile && /\.(md|markdown|txt|csv|tsv|pdf|html?|svg|docx?|xlsx?|pptx?)$/i.test(path.value)) {
    list.push({
      kind: "open", label: t("chat.open_in_system_application"), icon: "external",
      run: () => void run(() => props.reply!.openDeliveredFile!(absolute.value), t("chat.requested_opening_in_the_system")),
    });
  }
  if (!props.file.root && props.reply?.revealDeliveredFile) {
    list.push({
      kind: "reveal", label: t("chat.show_in_folder"), icon: "folder",
      run: () => void run(() => props.reply!.revealDeliveredFile!(props.file.path), t("chat.requested_showing_the_file_location")),
    });
  }
  list.push({
    kind: "copy", label: t("common.copy_path"), icon: "copy",
    run: () => void run(() => copyText(absolute.value), t("chat.path_copied")),
  });
  return list;
});
</script>

<template>
  <div class="delivery-file" :data-current="current ? '' : undefined">
    <button
      type="button"
      class="delivery-open"
      data-action="delivery.preview"
      :data-target="path"
      :disabled="!open"
      :title="`${absolute}\n${description}`"
      :aria-label="t('chat.preview_name', { name })"
      :aria-current="current ? 'true' : undefined"
      @click="open?.()"
    >
      <FileTypeIcon :path="file.path" />
      <span class="delivery-details">
        <span class="delivery-heading">
          <strong class="delivery-name"><span>{{ stem }}</span><span class="delivery-extension">{{ extension }}</span></strong>
          <span v-if="current" class="delivery-current">{{ t("chat.viewing") }}</span>
        </span>
        <small v-if="showLocation" class="delivery-location" :title="absolute">{{ location || t("chat.project_root") }}</small>
        <small class="delivery-description">{{ description }}</small>
      </span>
      <span v-if="open" class="delivery-cta" aria-hidden="true">{{ t("common.open") }}</span>
    </button>
    <TooltipButton
      ref="trigger"
      class="delivery-more"
      data-action="delivery.more"
      :data-target="path"
      :title="t('common.more_actions')"
      :aria-label="t('chat.more_actions_for_name', { name })"
      aria-haspopup="menu"
      :aria-expanded="menu"
      :disabled="feedback?.kind === 'busy'"
      @click="menu = !menu"
    >
      <StudioIcon name="more" />
    </TooltipButton>
    <DeliveryMenu
      v-if="menu"
      :anchor="anchorEl"
      :label="t('chat.file_actions_for_name', { name })"
      :target="path"
      :actions="actions"
      @close="menu = false"
    />
    <div v-if="feedback" class="delivery-feedback" :role="feedback.kind === 'error' ? 'alert' : 'status'" :data-kind="feedback.kind">{{ feedback.text }}</div>
  </div>
</template>
