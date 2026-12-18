<script lang="ts">
import type { StudioIconName } from "../StudioIcon.vue";

export interface DeliveryAction {
  kind: "add" | "open" | "reveal" | "copy";
  label: string;
  icon: StudioIconName;
  disabled?: boolean;
  title?: string;
  run: () => void;
}
</script>

<script setup lang="ts">
import { ref, watch } from "vue";
import { beside, pinToViewport, useFollow } from "../place";
import { useDismiss } from "../dismiss";
import StudioIcon from "../StudioIcon.vue";

const props = defineProps<{
  anchor: () => HTMLButtonElement | null;
  label: string;
  target: string;
  actions: DeliveryAction[];
}>();
const emit = defineEmits<{ close: [] }>();

const menu = ref<HTMLDivElement | null>(null);
const anchorRef = ref<HTMLElement | null>(props.anchor());

watch(() => props.anchor, (fn) => { anchorRef.value = fn(); }, { flush: "sync" });

function close() {
  const a = props.anchor();
  if (menu.value?.contains(document.activeElement)) a?.focus({ preventScroll: true });
  emit("close");
}

useDismiss(true, anchorRef as import("vue").Ref<HTMLElement | null>, close, menu);

function place() {
  const a = props.anchor();
  if (!a || !menu.value) return;
  const rect = a.getBoundingClientRect();
  const box = menu.value.getBoundingClientRect();
  pinToViewport(menu.value, rect.right - box.width, beside(rect, box.height, innerHeight, "below", 6));
}

useFollow(true, place);

const firstEnabled = props.actions.findIndex((a) => !a.disabled);

function onKeyDown(event: KeyboardEvent) {
  if (event.key === "Tab") { close(); return; }
  if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
  event.preventDefault();
  const items = [...(event.currentTarget as HTMLElement).querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)')];
  const at = items.indexOf(document.activeElement as HTMLButtonElement);
  const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
    : (at + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
  items[next]?.focus();
}
</script>

<template>
  <Teleport to="body">
    <div
      ref="menu"
      class="delivery-menu"
      role="menu"
      :aria-label="props.label"
      data-action="delivery.menu-navigation"
      @keydown="onKeyDown"
    >
      <button
        v-for="(action, index) in props.actions"
        :key="action.label"
        type="button"
        role="menuitem"
        :data-target="props.target"
        :data-action="action.kind === 'add' ? 'delivery.add-to-chat' : action.kind === 'open' ? 'workbench.open-file' : action.kind === 'reveal' ? 'workbench.reveal' : 'workbench.copy-path'"
        :disabled="action.disabled"
        :title="action.title"
        :autofocus="index === firstEnabled"
        @click="() => { close(); action.run(); }"
      >
        <StudioIcon :name="action.icon" />
        <span>{{ action.label }}</span>
      </button>
    </div>
  </Teleport>
</template>
