<script setup lang="ts">
import { onScopeDispose, onMounted, ref, watch, watchEffect, nextTick, computed } from "vue";
import { t } from "../i18n";
import { currentStep, stepDone, stepLabel, type PlanStep } from "../state/session";
import { onPlanProgressChange, showsPlanProgress } from "../state/prefs";
import { useExternal } from "../state/external";
import { useDismiss } from "./dismiss";
import { goalStatusText, goalStopText, goalTone, goalUsageLine, goalUsageText, workTime } from "./goalusage";
import { PlanSteps, stepOrdinal } from "./PlanSteps.vue";
import type { GoalRuntime } from "../port/session";
import RMark from "./RMark.vue";
import StudioIcon from "./StudioIcon.vue";

const props = defineProps<{
  plan: PlanStep[];
  goal?: string;
  goalStatus?: string;
  goalRuntime?: GoalRuntime;
  shown: boolean;
  running?: boolean;
  paused?: boolean;
  cardInView?: boolean;
  onJump?: () => void;
  onGoal?: (command: "pause" | "resume" | "clear") => void;
}>();

const progress = useExternal(onPlanProgressChange, showsPlanProgress);

const open = ref(false);
const root = ref<HTMLDivElement | null>(null);
const bar = ref<HTMLButtonElement | null>(null);
const list = ref<HTMLDivElement | null>(null);
const refocus = ref(false);

const put = () => { refocus.value = true; open.value = false; };
useDismiss(open, root, put);

const yields = computed(() => props.plan.length > 0 && (!!props.cardInView || !!props.paused));
const hidden = computed(() => (props.plan.length === 0 && !props.goal) || !props.shown || yields.value);

watch(hidden, (h) => { if (h) open.value = false; });

const asked = ref(false);
const leaving = ref(false);

watchEffect(() => {
  if (asked.value !== open.value) {
    asked.value = open.value;
    leaving.value = !open.value;
  }
});

const mounted = computed(() => open.value || leaving.value);

watch(leaving, async (lv) => {
  if (!lv) return;
  const playing = list.value?.getAnimations?.() ?? [];
  if (playing.length === 0) { leaving.value = false; return; }
  await Promise.allSettled(playing.map((a) => a.finished));
  leaving.value = false;
});

watch(mounted, async (m) => {
  if (m) {
    await nextTick();
    const strip = root.value;
    const composer = strip?.closest<HTMLElement>(".compose");
    if (strip && composer) {
      const fit = () => composer.style.setProperty("--todo-h", `${Math.ceil(strip.getBoundingClientRect().height)}px`);
      fit();
    }
  } else {
    const strip = root.value;
    const composer = strip?.closest<HTMLElement>(".compose");
    composer?.style.removeProperty("--todo-h");
  }
});

watch([mounted, () => refocus.value], ([m, rf]) => {
  if (!m && rf) { refocus.value = false; bar.value?.focus(); }
});

const done = computed(() => props.plan.filter(stepDone).length);
const now = computed(() => currentStep(props.plan));
const title = computed(() => props.plan.length ? t("plan.strip.title", { n: stepOrdinal(props.plan), total: props.plan.length }) : t("plan.strip.goal"));
const moving = computed(() => !!props.running && !props.paused);
const goalOnly = computed(() => props.plan.length === 0 && !!props.goal);
</script>

<template>
  <div
    v-if="!hidden"
    ref="root"
    class="studio-todo"
    :data-open="mounted ? '' : undefined"
    :data-goal="goalOnly ? '' : undefined"
  >
    <button
      ref="bar"
      type="button"
      class="studio-todo-sum"
      data-action="plan.fold"
      :aria-expanded="open"
      @click="open = !open"
    >
      <RMark v-if="moving && plan.length > 0" class="plan-spin" />
      <StudioIcon v-else :name="goalOnly ? 'target' : 'list'" />
      <b>{{ title }}</b>
      <span>{{ plan.length ? stepLabel(plan[now] ?? plan[0]) : goal }}</span>
      <span
        v-if="goalOnly && goalStatus"
        class="goal-st"
        :data-tone="goalTone(goalStatus)"
      >
        <i aria-hidden="true" />{{ goalStatusText(goalStatus) }}{{ goalRuntime && goalRuntime.workDurationMs > 0 ? ` · ${workTime(goalRuntime.workDurationMs)}` : "" }}
      </span>
      <span v-if="progress && plan.length > 0" class="studio-todo-steps" aria-hidden="true">
        <i v-for="(step, i) in plan" :key="i" :data-state="stepDone(step) ? 'done' : i === now ? 'current' : 'todo'" />
      </span>
      <StudioIcon name="down" class="studio-todo-fold" />
    </button>
    <div
      v-if="!mounted && progress && plan.length > 0"
      class="prog2 studio-todo-progress sr-only"
      role="progressbar"
      :aria-label="t('plan.strip.progress')"
      :aria-valuemin="0"
      :aria-valuemax="plan.length"
      :aria-valuenow="done"
    >
      <span class="track"><i :style="{ width: `${Math.round((done / plan.length) * 100)}%` }" /></span>
    </div>
    <div
      v-if="mounted"
      ref="list"
      class="studio-todo-body"
      :data-closing="leaving ? '' : undefined"
    >
      <div class="studio-todo-head">
        <RMark v-if="moving && plan.length > 0" class="plan-spin" />
        <StudioIcon v-else-if="goalOnly" name="target" />
        <b>{{ title }}</b>
        <span
          v-if="goalOnly && goalStatus"
          class="goal-st"
          :data-tone="goalTone(goalStatus)"
        >
          <i aria-hidden="true" />{{ goalStatusText(goalStatus) }}
        </span>
        <button
          v-if="onJump && plan.length > 0"
          type="button"
          class="studio-todo-jump"
          data-action="plan.jump"
          @click="() => { open = false; onJump?.(); }"
        >{{ t("plan.strip.jump") }}</button>
        <button
          type="button"
          class="studio-todo-close"
          data-action="plan.collapse"
          :aria-label="t('plan.strip.collapse')"
          :title="t('plan.strip.collapse')"
          @click="put"
        >
          <StudioIcon name="down" />
        </button>
      </div>
      <p v-if="goal" class="studio-todo-goal">{{ goal }}</p>
      <div v-if="goal && goalRuntime" class="studio-todo-usage" role="group" :aria-label="t('plan.goal.usage')">
        <p>
          <span v-if="goalRuntime.stopCause && goalStatus !== 'running'" class="goal-why">{{ goalStopText(goalRuntime.stopCause) }}</span>
          <template v-if="goalRuntime.stopCause && goalStatus !== 'running'"> · </template>
          <template v-if="goalOnly">{{ goalUsageLine(goalRuntime) }}</template>
          <template v-else>
            <b v-if="goalStatus">{{ goalStatusText(goalStatus) }}</b>
            <template v-if="goalStatus"> · </template>
            {{ goalUsageText(goalRuntime) }}
          </template>
        </p>
        <p v-if="goalRuntime.lastReason">{{ t("plan.goal.last_reason", { reason: goalRuntime.lastReason }) }}</p>
      </div>
      <div v-if="goalOnly && onGoal && goalStatus && goalStatus !== 'complete'" class="studio-todo-acts">
        <button v-if="goalStatus === 'running'" type="button" data-action="goal.pause" @click="onGoal?.('pause')">{{ t("plan.goal.pause") }}</button>
        <button v-else type="button" data-action="goal.resume" @click="onGoal?.('resume')">{{ t("plan.goal.resume") }}</button>
        <button type="button" data-action="goal.clear" @click="onGoal?.('clear')">{{ t("plan.goal.end") }}</button>
      </div>
      <PlanSteps :steps="plan" :state="moving ? 'moving' : 'still'" />
    </div>
  </div>
</template>
