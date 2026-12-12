<script setup lang="ts">
import { onMounted, onUnmounted, ref, watch } from "vue";
import { t } from "../../i18n";

const props = defineProps<{
  title: string;
  body: string;
  action: string;
  onAction: () => void;
  waitS?: number;
  retryWhenOnline?: boolean;
  info?: boolean;
}>();

const left = ref(props.waitS ?? 0);
let timer: ReturnType<typeof setInterval> | undefined;

watch(() => props.waitS, (wait) => {
  left.value = wait ?? 0;
  if (timer) { clearInterval(timer); timer = undefined; }
  if ((wait ?? 0) <= 0) return;
  timer = setInterval(() => {
    left.value = left.value <= 1 ? (clearInterval(timer), (timer = undefined), 0) : left.value - 1;
  }, 1000);
});

watch(() => props.retryWhenOnline, (retry) => {
  if (!retry) return;
  addEventListener("online", props.onAction);
});

onMounted(() => {
  if (props.retryWhenOnline) addEventListener("online", props.onAction);
});
onUnmounted(() => {
  if (timer) clearInterval(timer);
  removeEventListener("online", props.onAction);
});

const label = () => (left.value > 0 ? t("{action}（{n}）", { action: props.action, n: left.value }) : props.action);
</script>

<template>
  <div :class="info ? 'remote-closed info' : 'remote-closed'" role="alert" :aria-label="title">
    <span aria-hidden="true" />
    <div>
      <b>{{ title }}</b>
      <p>{{ body }}</p>
    </div>
    <button :disabled="left > 0" @click="onAction()">{{ label() }}</button>
  </div>
</template>
