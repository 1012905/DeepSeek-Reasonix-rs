<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from "vue";
import { seconds } from "../i18n/format";
import { t } from "../i18n";
import StudioIcon from "./StudioIcon.vue";

const props = defineProps<{
  onRetry?: () => void;
}>();

const STILL_READING_MS = 15_000;

const since = ref(Date.now());
const now = ref(Date.now());
let timer = 0;

onMounted(() => {
  timer = window.setInterval(() => { now.value = Date.now(); }, 1000);
});

onBeforeUnmount(() => { window.clearInterval(timer); });

const ms = () => now.value - since.value;
const slow = () => ms() >= STILL_READING_MS;

const retry = () => {
  since.value = Date.now();
  now.value = Date.now();
  props.onRetry?.();
};
</script>

<template>
  <div class="ws-empty ws-reading" role="status" aria-busy="true">
    <StudioIcon name="clock" />
    <span>{{ slow() ? t("workbench.still_reading_the_first_read") : t("workbench.reading_folders") }}</span>
    <span v-if="ms() >= 1000" class="ws-reading-t" aria-hidden="true">{{ seconds(ms(), 0) }}</span>
    <button v-if="slow() && onRetry" type="button" class="ws-reading-retry" data-action="tree.retry" @click="retry">
      {{ t("common.retry") }}
    </button>
  </div>
</template>
