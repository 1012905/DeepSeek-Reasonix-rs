<script setup lang="ts">
import { onScopeDispose, onMounted, ref, watch } from "vue";
import { elapsed } from "../i18n/format";
import { useShown, usePageVisible } from "./shown";

const props = defineProps<{ since: number }>();

const shown = useShown();
const visible = usePageVisible();
const now = ref(Date.now());

let id = 0;

function start() {
  stop();
  now.value = Date.now();
  if (!shown || !visible.value) return;
  id = window.setInterval(() => { now.value = Date.now(); }, 1000);
}

function stop() {
  if (id) { clearInterval(id); id = 0; }
}

onMounted(start);
onScopeDispose(stop);
watch([() => props.since, visible], start);
</script>

<template>
  <span class="studio-runclock" aria-hidden="true">{{ elapsed(Math.max(0, now - props.since)) }}</span>
</template>
