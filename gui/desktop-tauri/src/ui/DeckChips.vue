<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from "vue";
import { t } from "../i18n";
import { reason } from "../i18n/kernel";
import type { JobEntry, JobOutput } from "../port/port";
import type { ProcessEntry } from "../port/process";
import StudioIcon from "./StudioIcon.vue";
import AgentDeck from "./AgentDeck.vue";
import { AgentRunOpener } from "./cards/SubagentGroup.vue";
import JobDeck from "./JobDeck.vue";
import ProcessDeck from "./ProcessDeck.vue";
import { agentsIn } from "./panels/derive";

export type Deck = "" | "agents" | "jobs" | "processes";

type Task = Extract<import("../state/session").Item, { t: "tool" }>;

const props = defineProps<{
  tasks: Task[];
  jobs: JobEntry[];
  open: Deck;
  onOpen: (next: (was: Deck) => Deck) => void;
  onCancelJob?: (id: string) => Promise<void>;
  onReadJob?: (id: string) => Promise<JobOutput>;
  onOpenRun?: (call: string) => Promise<boolean>;
  onStopCall?: (callId: string) => void;
  onClearJobs?: (ids: string[]) => void;
  onOpenJob?: (job: JobEntry) => void;
  onReadProcesses?: () => Promise<ProcessEntry[]>;
}>();

const processes = ref<ProcessEntry[]>([]);
const processError = ref("");
const viewing = ref("");
const viewingJob = ref("");

const viewed = computed(() => viewing.value ? props.tasks.find((x) => x.id === viewing.value) : undefined);

watch(viewed, (v) => { if (!v) viewing.value = ""; });

const shut = () => props.onOpen(() => "");

async function openTask(id: string) {
  const call = props.tasks.find((x) => x.id === id)?.tool.id;
  if (call && props.onOpenRun && await props.onOpenRun(call)) return;
  viewing.value = id;
}

watch(() => props.open, async (val) => {
  if (val !== "processes" || !props.onReadProcesses) return;
  try {
    processes.value = await props.onReadProcesses();
    processError.value = "";
  } catch (e) {
    processes.value = [];
    processError.value = reason(e);
  }
});

const liveAgents = computed(() => agentsIn(props.tasks.filter((x) => x.running)));
const liveJobs = computed(() => props.jobs.filter((j) => j.status === "running").length);

const seenFailed = ref<ReadonlySet<string>>(new Set());
const failedJobs = computed(() => props.jobs.filter((j) => j.status === "failed" && !seenFailed.value.has(j.id)).length);

watch(() => props.open, (val) => {
  if (val !== "jobs") return;
  const failed = props.jobs.filter((j) => j.status === "failed" && !seenFailed.value.has(j.id));
  if (failed.length) seenFailed.value = new Set([...seenFailed.value, ...failed.map((j) => j.id)]);
});

const agentsBox = ref<HTMLDivElement | null>(null);
</script>

<template>
  <template v-if="tasks.length > 0 || jobs.length > 0">
    <div v-if="tasks.length > 0" ref="agentsBox" class="studio-deck-anchor" :data-open="open === 'agents' ? '' : undefined">
      <button
        type="button"
        class="studio-deckchip"
        data-action="deck.agents"
        :aria-label="t('common.subagents')"
        :title="t('common.subagents')"
        :data-live="liveAgents ? '' : undefined"
        :aria-expanded="open === 'agents'"
        aria-haspopup="dialog"
        @click="onOpen((was) => was === 'agents' ? '' : 'agents')"
      >
        <StudioIcon name="branch" />
        <i v-if="liveAgents > 0" class="agent-live" aria-hidden="true" />
        <b>{{ liveAgents || agentsIn(tasks) }}</b>
        <span>{{ liveAgents ? t("subagent.subagents_running") : t("subagent.subagents_all_finished") }}</span>
      </button>
      <div class="studio-deck-pop" role="dialog" :aria-label="t('common.subagents')">
        <AgentDeck :tasks="tasks" :on-stop="onStopCall" :on-open="(id) => { shut(); void openTask(id); }" />
      </div>
    </div>
    <div v-if="onReadProcesses" class="studio-deck-anchor" :data-open="open === 'processes' ? '' : undefined">
      <button
        type="button"
        class="studio-deckchip"
        data-action="deck.processes"
        :aria-label="t('subagent.process.chip')"
        :title="t('subagent.process.chip')"
        :data-live="liveAgents || liveJobs ? '' : undefined"
        :aria-expanded="open === 'processes'"
        aria-haspopup="dialog"
        @click="onOpen((was) => was === 'processes' ? '' : 'processes')"
      >
        <StudioIcon name="play" />
        <span>{{ t("subagent.process.chip") }}</span>
      </button>
      <div class="studio-deck-pop" role="dialog" :aria-label="t('subagent.process.chip')">
        <ProcessDeck :rows="processes" :error="processError" />
      </div>
    </div>
    <div v-if="jobs.length > 0" class="studio-deck-anchor" :data-open="open === 'jobs' ? '' : undefined">
      <button
        type="button"
        class="studio-deckchip"
        data-action="deck.jobs"
        :aria-label="t('common.background_jobs')"
        :title="t('common.background_jobs')"
        :data-live="liveJobs ? '' : undefined"
        :data-failed="!liveJobs && failedJobs ? '' : undefined"
        :aria-expanded="open === 'jobs'"
        aria-haspopup="dialog"
        @click="onOpen((was) => was === 'jobs' ? '' : 'jobs')"
      >
        <i v-if="liveJobs > 0" class="agent-live" aria-hidden="true" />
        <StudioIcon name="play" />
        <b>{{ liveJobs || failedJobs || jobs.length }}</b>
        <span>{{ liveJobs ? t("subagent.background_jobs_running") : failedJobs ? t("subagent.background_jobs_failed") : t("subagent.background_jobs_done") }}</span>
      </button>
      <div class="studio-deck-pop" role="dialog" :aria-label="t('common.background_jobs')">
        <JobDeck
          :jobs="jobs"
          :on-cancel="onCancelJob"
          :on-clear="onClearJobs"
          :on-view="(onOpenJob || onReadJob) ? (id) => { shut(); const job = jobs.find((j) => j.id === id); if (onOpenJob && job) onOpenJob(job); else viewingJob = id; } : undefined"
        />
      </div>
    </div>
  </template>
</template>
