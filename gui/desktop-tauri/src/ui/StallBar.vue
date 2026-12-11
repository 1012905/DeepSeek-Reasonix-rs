<script lang="ts">
export type StallAction = "stop" | "mute" | "continue" | "dismiss";
</script>

<script setup lang="ts">
import { t } from "../i18n";
import type { Stall } from "../state/session_types";
import StudioIcon from "./StudioIcon.vue";

const props = defineProps<{ stall: Stall }>();
const emit = defineEmits<{ act: [a: StallAction] }>();

function said(): string {
  if (props.stall.cause === "tokens") return t("composer.about_n_the_context_window", { n: props.stall.tokenMultiple });
  if (props.stall.cause === "perseveration") return t("composer.the_model_is_repeating_the");
  return t("composer.no_observable_progress_for_n", { n: props.stall.idleRounds });
}

function why(): string {
  if (props.stall.cause === "tokens") return t("composer.n_tokens_in_all", { n: props.stall.promptTokens.toLocaleString() });
  if (props.stall.cause === "perseveration") return t("composer.the_same_block_is_being");
  return t("composer.no_file_changed_no_check");
}
</script>

<template>
  <div
    class="rtbar stallbar"
    data-lvl="warn"
    role="status"
    :data-paused="props.stall.paused ? '' : undefined"
  >
    <StudioIcon name="warning" />
    <span class="t">{{ props.stall.paused ? t("composer.task_paused_s", { s: said() }) : said() }}</span>
    <span class="why" :title="why()">{{ why() }}</span>
    <template v-if="props.stall.paused">
      <button data-action="stall.continue" @click="emit('act', 'continue')">{{ t("composer.continue_resets_the_count") }}</button>
      <button data-action="stall.dismiss" @click="emit('act', 'dismiss')">{{ t("common.stop") }}</button>
    </template>
    <template v-else>
      <button data-action="stall.stop" @click="emit('act', 'stop')">{{ t("common.stop") }}</button>
      <button data-action="stall.mute" @click="emit('act', 'mute')">{{ t("composer.dont_show_again_this_session") }}</button>
    </template>
  </div>
</template>
