<script setup lang="ts">
import { t } from "../i18n";
import RMark from "./RMark.vue";
import RunClock from "./RunClock.vue";
import RunTokens from "./RunTokens.vue";

const props = defineProps<{
  label: string;
  running: boolean;
  blocked: boolean;
  since?: number;
  sent: number;
  received: number;
  estimated: boolean;
}>();
</script>

<template>
  <div
    class="studio-runstate"
    role="status"
    aria-live="polite"
    :data-running="props.running && !props.blocked ? '' : undefined"
    :data-waiting="props.blocked ? '' : undefined"
    :data-idle="props.running || props.blocked ? undefined : ''"
  >
    <span class="studio-runlabel">
      <RMark />
      <span class="sr-only">{{ t(props.label) }}</span>
      <RunClock v-if="props.running && props.since !== undefined" :since="props.since" />
    </span>
    <RunTokens :sent="props.sent" :received="props.received" :estimated="props.estimated" />
  </div>
</template>
