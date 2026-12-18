<script setup lang="ts">
import { onMounted, onUnmounted, ref, watch, type Ref } from "vue";
import { t } from "../i18n";
import { reach, type Direction } from "./jumpreach";
import StudioIcon from "./StudioIcon.vue";
import TooltipButton from "./TooltipButton.vue";

const props = defineProps<{
  scroll: Ref<HTMLDivElement | null>;
  flow: Ref<HTMLDivElement | null>;
  active: boolean;
  onJump: (dir: Direction, step: boolean) => void;
}>();

const NONE = { up: false, down: false };
const shown = ref(NONE);
let frame = 0;

function measure() {
  frame = 0;
  const root = props.scroll.value;
  if (!root) return;
  const next = reach(root.scrollTop, root.clientHeight, root.scrollHeight);
  if (shown.value.up !== next.up || shown.value.down !== next.down) shown.value = next;
}

function ask() {
  if (!frame) frame = requestAnimationFrame(measure);
}

let observer: ResizeObserver | null = null;

function setup() {
  const root = props.scroll.value;
  if (!root || !props.active) {
    shown.value = NONE;
    cleanup();
    return;
  }
  measure();
  root.addEventListener("scroll", ask, { passive: true });
  observer = new ResizeObserver(ask);
  observer.observe(root);
  if (props.flow.value) observer.observe(props.flow.value);
}

function cleanup() {
  const root = props.scroll.value;
  if (frame) { cancelAnimationFrame(frame); frame = 0; }
  root?.removeEventListener("scroll", ask);
  observer?.disconnect();
  observer = null;
}

onMounted(setup);
onUnmounted(cleanup);
watch([() => props.scroll.value, () => props.flow.value, () => props.active], () => { cleanup(); setup(); });
</script>

<template>
  <div v-if="shown.up || shown.down" class="scrolljump">
    <div>
      <TooltipButton
        v-if="shown.up"
        data-action="transcript.scroll"
        data-value="up"
        :aria-label="t('chat.back_to_top')"
        :title="t('chat.back_to_top_shift_click')"
        @click="(e: MouseEvent) => props.onJump('up', e.shiftKey)"
      >
        <StudioIcon name="down" />
      </TooltipButton>
      <TooltipButton
        v-if="shown.down"
        data-action="transcript.scroll"
        data-value="down"
        :aria-label="t('chat.jump_to_latest')"
        :title="t('chat.jump_to_latest_shift_click')"
        @click="(e: MouseEvent) => props.onJump('down', e.shiftKey)"
      >
        <StudioIcon name="down" />
      </TooltipButton>
    </div>
  </div>
</template>
