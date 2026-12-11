<script setup lang="ts">
import { onScopeDispose, ref, watch } from "vue";
import { t } from "../i18n";
import { tokens as tokenCount } from "../i18n/format";
import StudioIcon from "./StudioIcon.vue";

const props = defineProps<{ sent: number; received: number; estimated: boolean }>();

const upLit = ref(false);
const downLit = ref(false);

let upTimer = 0;
let downTimer = 0;

watch(() => props.sent, (n, prev) => {
  if (n === prev) return;
  upLit.value = true;
  clearTimeout(upTimer);
  upTimer = window.setTimeout(() => { upLit.value = false; }, 520);
});

watch(() => props.received, (n, prev) => {
  if (n === prev) return;
  downLit.value = true;
  clearTimeout(downTimer);
  downTimer = window.setTimeout(() => { downLit.value = false; }, 520);
});

onScopeDispose(() => {
  clearTimeout(upTimer);
  clearTimeout(downTimer);
});
</script>

<template>
  <span
    v-if="props.sent + props.received > 0"
    class="studio-runtokens"
    :title="props.estimated ? t('composer.tokens_sent_this_turn_arriving') : t('composer.tokens_sent_and_received_this')"
  >
    <span data-io="up" :data-landed="upLit ? '' : undefined">
      <StudioIcon name="arrow" />
      <b>{{ tokenCount(props.sent) }}</b>
    </span>
    <span data-io="down" :data-landed="downLit ? '' : undefined" :data-est="props.estimated ? '' : undefined">
      <StudioIcon name="arrow" />
      <b>{{ tokenCount(props.received) }}</b>
    </span>
    <small>{{ props.estimated ? t('tokens ≈') : 'tokens' }}</small>
  </span>
</template>
