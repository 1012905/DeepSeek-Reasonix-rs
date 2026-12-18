<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from "vue";
import { t } from "../i18n";
import type { ApprovalMode } from "../port/port";
import { approvalName } from "./approvals";
import { useDismiss } from "./dismiss";
import { chord } from "./keys";
import { useDestinations } from "./navdest";
import { pinToViewport, beside } from "./place";
import UpdateDot from "./UpdateDot.vue";
import { MASK, useHidesAmounts } from "./wallet";
import StudioIcon, { type StudioIconName } from "./StudioIcon.vue";

const props = defineProps<{
  wallet?: string;
  approval?: ApprovalMode;
  online?: number;
  onSettings: (section?: string) => void;
  onFiles?: () => void;
}>();

const destinations = useDestinations();
const hideAmounts = useHidesAmounts();
const open = ref(false);
const root = ref<HTMLDivElement | null>(null);
const menu = ref<HTMLDivElement | null>(null);
const toggle = ref<HTMLButtonElement | null>(null);
let timer: ReturnType<typeof setTimeout> | undefined;
const cancel = () => { if (timer !== undefined) { clearTimeout(timer); timer = undefined; } };
const close = () => {
  cancel();
  if (menu.value?.contains(document.activeElement)) toggle.value?.focus();
  open.value = false;
};
useDismiss(open, root, close, menu);
onUnmounted(cancel);

const enter = () => {
  cancel();
  if (destinations.value.length) timer = setTimeout(() => { if (!open.value) open.value = true; }, 160);
};
const leave = () => {
  cancel();
  if (!menu.value?.contains(document.activeElement)) timer = setTimeout(close, 180);
};

function placeMenu() {
  if (!root.value || !menu.value) return;
  const anchor = root.value.getBoundingClientRect();
  pinToViewport(
    menu.value,
    anchor.left,
    beside(anchor, menu.value.getBoundingClientRect().height, innerHeight, "above", 6),
  );
}

watch(open, async (isOpen) => {
  if (!isOpen) return;
  await nextTick();
  placeMenu();
});

function onMenuKey(event: KeyboardEvent) {
  if (event.key === "Tab") { close(); return; }
  const step = ({ ArrowDown: 1, ArrowUp: -1, ArrowRight: 1, ArrowLeft: -1 } as Record<string, number>)[event.key];
  if (step === undefined) return;
  event.preventDefault();
  const host = menu.value;
  if (!host) return;
  const buttons = [...host.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")];
  const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
  const next = (at + step + buttons.length) % buttons.length;
  buttons[next]?.focus();
}

const settings = () => { close(); props.onSettings(); };

const ICONS: Record<string, string> = {
  usage: "usage",
  files: "folder",
  tools: "shield",
  ext: "plug",
  memory: "brain",
  remote: "server",
};

function reading(mark: string): string {
  if (mark === "usage") return props.wallet ? (hideAmounts.value ? MASK : props.wallet) : "";
  if (mark === "remote" && (props.online ?? 0) > 0) return t("common.n_online", { n: props.online ?? 0 });
  if (mark === "tools" && props.approval) return approvalName(props.approval);
  return "";
}

function pick(mark: string, section: string) {
  close();
  if (mark === "files") { props.onFiles?.(); return; }
  props.onSettings(mark === "usage" ? "spend" : mark === "ext" ? "extensions" : section);
}

const walletTitle = computed(() => t("session.sidebar_shortcuts"));
</script>

<template>
  <div
    ref="root"
    class="studio-tools"
    @pointerenter="(e) => { if (e.pointerType !== 'touch') enter(); }"
    @pointerleave="leave"
  >
    <div class="studio-tools-row">
      <button
        class="studio-settings"
        data-action="chrome.settings"
        :aria-label="t('common.settings')"
        :title="`${t('common.settings')} ${chord(',')}`"
        @click="settings"
      >
        <StudioIcon name="settings" />
        <span>{{ t("common.settings") }}</span>
        <UpdateDot />
      </button>
      <button
        v-if="destinations.length > 0"
        ref="toggle"
        class="studio-tools-toggle"
        data-action-click="sidebar.tools"
        data-action-keydown="sidebar.tools"
        :aria-label="walletTitle"
        aria-haspopup="menu"
        :aria-expanded="open"
        @click="() => { cancel(); open = !open; }"
        @keydown="(e) => {
          if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
          e.preventDefault(); cancel(); open = true;
        }"
      >
        <StudioIcon name="up" />
      </button>
    </div>
    <Teleport to="body">
      <div
        v-if="destinations.length > 0"
        v-show="open"
        ref="menu"
        class="studio-quicknav"
        role="menu"
        :aria-label="walletTitle"
        @pointerenter="cancel"
        @pointerleave="leave"
        @keydown="onMenuKey"
      >
        <button
          v-for="[mark, labelKey, section] in destinations"
          :key="mark"
          role="menuitem"
          tabindex="-1"
          :class="mark === 'usage' ? 'studio-wallet' : undefined"
          :data-action="mark === 'files' ? 'files.open' : 'settings.section'"
          :data-value="mark === 'files' ? undefined : section"
          :aria-label="reading(mark) ? `${t(labelKey)} · ${reading(mark)}` : t(labelKey)"
          @click="pick(mark, section)"
        >
          <StudioIcon :name="(ICONS[mark] ?? 'usage') as StudioIconName" />
          <span>{{ t(labelKey) }}</span>
          <small v-if="reading(mark)">{{ reading(mark) }}</small>
        </button>
      </div>
    </Teleport>
  </div>
</template>
