<script setup lang="ts">
import { computed, ref } from "vue";
import { t } from "../i18n";
import { money } from "../i18n/format";
import type { ContextBreakdown, McpEntry } from "../port/port";
import type { CurrencyAmount, Metrics } from "../state/session_types";
import type { SpeedSummary } from "./speed";
import { cacheRate as rateOf } from "../state/overview";
import { setHidesAmounts } from "../state/prefs";
import { MASK, useHidesAmounts } from "./wallet";
import { useDismiss } from "./dismiss";
import Spark from "./Spark.vue";
import StudioIcon from "./StudioIcon.vue";
import TariffChip from "./TariffChip.vue";
import type { Tariff } from "../port/session";

const props = defineProps<{
  tps: number;
  trail: number[];
  running: boolean;
  speed: SpeedSummary;
  metrics: Pick<Metrics, "hit" | "miss">;
  ctx: ContextBreakdown | null;
  mcp: McpEntry[];
  cost: CurrencyAmount[];
  turnCost?: CurrencyAmount[];
  tariff?: Tariff;
  onTariffFlip?: () => void;
  onSettings: (section?: string) => void;
}>();

const hideAmounts = useHidesAmounts();

const meterOpen = ref(false);
const meterRef = ref<HTMLDivElement | null>(null);
useDismiss(meterOpen, meterRef, () => { meterOpen.value = false; });

const overviewOpen = ref(false);
const overviewRef = ref<HTMLDivElement | null>(null);
useDismiss(overviewOpen, overviewRef, () => { overviewOpen.value = false; });

const ratio = computed(() => rateOf(props.metrics.hit, props.metrics.miss));
const cacheRate = computed(() => ratio.value === null ? null : Math.floor(ratio.value * 100));

const contextPercent = computed(() => {
  const c = props.ctx;
  if (!c || c.window <= 0) return 0;
  return Math.min(100, Math.round((c.used / c.window) * 100));
});

const turnCostList = computed(() => props.turnCost ?? []);
</script>

<template>
  <div class="studio-meterrail" ref="meterRef" :aria-label="t('composer.run_metrics')">
    <div class="studio-speed-anchor">
      <button
        class="studio-meter-static studio-meter-speed"
        type="button"
        :aria-label="t('composer.view_generation_speed_details')"
      >
        <Spark :points="props.trail" :w="44" :h="13" />
        <b>{{ props.tps > 0 ? props.tps.toFixed(1) : '—' }}</b>
        <span>tok/s</span>
        <i :data-live="props.running ? '' : undefined" aria-hidden="true" />
      </button>
      <div class="studio-speed-detail" role="tooltip">
        <header>
          <b>{{ t('composer.generation_speed') }}</b>
          <small>{{ props.running ? t('composer.live') : t('composer.latest_run') }}</small>
        </header>
        <dl>
          <div><dt>{{ t('composer.current_rate') }}</dt><dd>{{ props.tps > 0 ? `${props.tps.toFixed(1)} tok/s` : '—' }}</dd></div>
          <div><dt>{{ t('composer.run_average') }}</dt><dd>{{ props.speed.average > 0 ? `${props.speed.average.toFixed(1)} tok/s` : '—' }}</dd></div>
          <div><dt>{{ t('composer.time_to_first_token') }}</dt><dd>{{ props.speed.firstToken > 0 ? `${props.speed.firstToken.toFixed(2)}s` : '—' }}</dd></div>
          <div><dt>{{ t('composer.run_output') }}</dt><dd>{{ props.speed.output > 0 ? t('{n} tokens', { n: props.speed.output.toLocaleString() }) : '—' }}</dd></div>
          <div><dt>{{ t('composer.model_time') }}</dt><dd>{{ props.speed.modelSeconds > 0 ? `${props.speed.modelSeconds.toFixed(1)}s` : '—' }}</dd></div>
        </dl>
        <p>{{ t('composer.current_rate_estimates_the_latest') }}</p>
      </div>
    </div>

    <div class="studio-overview-anchor" ref="overviewRef" :data-open="overviewOpen ? '' : undefined">
      <button
        class="studio-meter-cache"
        type="button"
        data-action="metrics.details"
        data-value="overview"
        :aria-expanded="overviewOpen"
        aria-haspopup="dialog"
        :aria-label="t('composer.open_the_session_overview')"
        :title="cacheRate === null ? t('composer.no_cache_data_yet') : t('composer.hit_hit_miss_miss', { hit: metrics.hit.toLocaleString(), miss: metrics.miss.toLocaleString() })"
        @click="() => { meterOpen = false; overviewOpen = !overviewOpen; }"
      >
        <StudioIcon name="bolt" />
        <span>{{ t('composer.cache') }}</span>
        <b>{{ cacheRate === null ? '—' : `${cacheRate}%` }}</b>
      </button>
    </div>

    <template v-if="props.ctx && props.ctx.window > 0">
      <div class="studio-context-anchor" :data-open="meterOpen ? '' : undefined">
        <button
          class="studio-meter-context"
          :data-level="contextPercent >= 80 ? 'high' : undefined"
          data-action="metrics.details"
          data-value="context"
          :aria-expanded="meterOpen"
          aria-haspopup="dialog"
          :aria-label="t('composer.view_context_and_compaction')"
          @click="() => { overviewOpen = false; meterOpen = !meterOpen; }"
        >
          <span class="studio-context-ring" :style="{ '--fill': `${contextPercent}%` }" aria-hidden="true" />
          <span>{{ t('common.context') }}</span>
          <b>{{ contextPercent }}%</b>
        </button>
      </div>
    </template>

    <TariffChip v-if="props.tariff" :tariff="props.tariff" :on-flip="props.onTariffFlip ?? (() => {})" />

    <span v-if="props.cost.length > 0" class="studio-meter-cost">
      <StudioIcon name="coin" />
      <span>{{ t('common.this_session_2') }}</span>
      <b v-if="hideAmounts">{{ MASK }}</b>
      <template v-else>
        <b v-for="m in props.cost" :key="m.currency">{{ money(m.amount, m.currency) }}</b>
      </template>
    </span>

    <span v-if="props.cost.length > 0 && turnCostList.some((m) => m.amount > 0)" class="studio-meter-cost">
      <span>{{ t('composer.this_turn') }}</span>
      <b v-if="hideAmounts">{{ MASK }}</b>
      <template v-else>
        <b v-for="m in turnCostList" :key="m.currency">{{ money(m.amount, m.currency) }}</b>
      </template>
    </span>

    <button
      class="studio-meter-mask"
      type="button"
      data-action="metrics.hide-amounts"
      :aria-pressed="hideAmounts"
      :aria-label="hideAmounts ? t('composer.show_amounts') : t('composer.hide_amounts')"
      :title="hideAmounts ? t('composer.show_amounts') : t('composer.hide_amounts')"
      @click="setHidesAmounts(!hideAmounts)"
    >
      <StudioIcon :name="hideAmounts ? 'eyeoff' : 'eye'" />
    </button>

    </div>
</template>
