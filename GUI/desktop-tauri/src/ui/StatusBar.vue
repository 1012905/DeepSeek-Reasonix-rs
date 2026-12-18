<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { t } from "../i18n";
import { moneyList } from "../i18n/format";
import type { SessionStatus } from "../port/session";
import type { Sample } from "../port/tokens";
import type { TrajRow } from "../state/trajectory";
import { setShowsStatusBar, useStatusBarVisible } from "../state/prefs";
import { useRate } from "./num";
import { useHidesAmounts, MASK } from "./wallet";
import StudioIcon from "./StudioIcon.vue";
import {
  cachePercent,
  contextPercent,
  fallbackSpeed,
  sessionCost,
  turnCount,
} from "./statusbar";

interface Props {
  status: SessionStatus | null;
  running: boolean;
  traj: TrajRow[];
  samples: Sample[];
}

const props = defineProps<Props>();

// The preference lives in localStorage like the other composer presentation
// choices; the hook re-renders this line when it flips, here or in another tab.
const externalVisible = useStatusBarVisible();
const shown = ref(externalVisible.value);
watch(externalVisible, (v) => {
  shown.value = v;
});
const hideAmounts = useHidesAmounts();

// Live rate over the short arrival window. The window expires by wall clock:
// once the newest sample ages out, `useRate` drops the figure to zero in a
// single step rather than sliding the last rate down through readings no
// arrival produced (the 2.14.0 lesson).
const live = useRate(() => props.samples, () => props.running);

// "Current value": the short-window live rate while a turn streams.
// "Fallback value": the latest turn's average model throughput, shown once the
// live rate has expired or there is no live reading yet.
const speed = computed(() => {
  const fallback = fallbackSpeed(props.traj);
  const current = live.value > 0 ? live.value : 0;
  return { current, fallback, shown: current > 0 ? current : fallback, live: current > 0 };
});

const cache = computed(() => cachePercent(props.status));
const context = computed(() => contextPercent(props.status));
const turns = computed(() => turnCount(props.traj));
const cost = computed(() => sessionCost(props.status));

const costText = computed(() => {
  if (hideAmounts.value) return MASK;
  if (cost.value.kind === "buckets") {
    return moneyList(cost.value.list);
  }
  return "—";
});

const toggle = () => setShowsStatusBar(!externalVisible.value);
const eyeLabel = computed(() =>
  shown.value ? t("composer.status_hide_bar") : t("composer.status_show_bar"),
);
</script>

<template>
  <div class="statusbar" role="group" :aria-label="t('composer.status_bar')">
    <template v-if="shown">
      <span class="sb-speed" :data-live="speed.live ? '' : undefined" :title="t('composer.view_generation_speed_details')">
        <b>{{ speed.shown > 0 ? speed.shown.toFixed(1) : "—" }}</b><span class="u">tok/s</span>
      </span>
      <span class="sb-sep" aria-hidden="true">·</span>
      <span class="sb-cache" :title="t('composer.cache')">
        <span>{{ t("composer.cache") }}</span><b>{{ cache === null ? "—" : `${cache}%` }}</b>
      </span>
      <template v-if="context !== null">
        <span class="sb-sep" aria-hidden="true">·</span>
        <span class="sb-context" :title="t('common.context')">
          <span>{{ t("common.context") }}</span><b>{{ `${context}%` }}</b>
        </span>
      </template>
      <span class="sb-sep" aria-hidden="true">·</span>
      <span class="sb-turns" :title="t('composer.status_turns')">
        <span>{{ t("composer.status_turns") }}</span><b>{{ turns }}</b>
      </span>
      <span class="sb-sep" aria-hidden="true">·</span>
      <span class="sb-cost" :title="t('common.this_session_2')">
        <span>{{ t("common.this_session_2") }}</span><b>{{ costText }}</b>
      </span>
    </template>
    <button
      type="button"
      class="sb-eye"
      :aria-pressed="shown"
      :aria-label="eyeLabel"
      :title="eyeLabel"
      @click="toggle"
    >
      <StudioIcon :name="shown ? 'eye' : 'eyeoff'" />
    </button>
  </div>
</template>
