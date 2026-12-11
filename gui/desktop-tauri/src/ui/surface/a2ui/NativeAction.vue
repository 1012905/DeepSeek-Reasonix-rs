<script setup lang="ts">
import { computed, onMounted, reactive, ref } from "vue";
import { t } from "../../../i18n";
import { reason } from "../../../i18n/kernel";
import type { SurfaceActionPort, SurfaceActionRecord } from "../../../port/surface";
import type { SurfaceSpec } from "../spec";
import { createSurfaceRuntime } from "./runtime";
import SurfaceView from "./SurfaceView.vue";

const props = defineProps<{
  spec: SurfaceSpec;
  callId: string;
  port?: SurfaceActionPort;
}>();

const state = ref<SurfaceActionRecord | undefined>(undefined);
const loadError = ref("");
const error = ref("");
const busy = ref(false);
const delivery = ref<"queue" | "steer">("queue");
const requestBody = ref<{ body: string; id: string } | undefined>(undefined);

const restored = computed(() => state.value?.status ? state.value.action.values : undefined);
const runtime = computed(() => createSurfaceRuntime(props.spec.body, restored.value));
const values = reactive<Record<string, unknown>>({});
const sealed = computed(() => state.value?.status === "accepted" || !state.value?.active);

function answers() {
  const rt = runtime.value;
  for (const [k, v] of Object.entries(values)) rt.values[k] = v;
  return rt.answers();
}

const valid = computed(() => answers().valid);

let generation = 0;

async function refresh(): Promise<SurfaceActionRecord | undefined> {
  const id = ++generation;
  if (!props.port) { loadError.value = t("chat.this_surface_has_expired_wait"); return; }
  try {
    const next = await props.port.surfaceActionState(props.callId);
    if (id === generation) {
      state.value = next;
      loadError.value = "";
      const rval = next.status ? next.action.values : {};
      for (const k of Object.keys(values)) delete values[k];
      for (const [k, v] of Object.entries(rval ?? {})) values[k] = v;
      return next;
    }
  } catch (e) {
    if (id === generation) loadError.value = reason(e);
  }
}

async function send(actionId: string) {
  if (!state.value || !props.port || busy.value || sealed.value || !valid.value) return;
  const ans = answers();
  const body = JSON.stringify([actionId, delivery.value, ans.values]);
  if (requestBody.value?.body !== body) requestBody.value = { body, id: crypto.randomUUID() };
  const action = { ...state.value.action, actionId, values: ans.values, requestId: requestBody.value.id };
  busy.value = true;
  error.value = "";
  try {
    const rec = await props.port.surfaceAction({ action, delivery: delivery.value });
    state.value = { ...state.value, action, itemId: rec.itemId, status: "accepted", canWithdraw: true };
    void refresh();
  } catch (e) {
    const recovered = await refresh();
    error.value = recovered?.status === "accepted" && recovered.action.requestId === action.requestId ? "" : reason(e);
  } finally {
    busy.value = false;
  }
}

async function withdraw() {
  if (!props.port || !state.value?.itemId || busy.value) return;
  busy.value = true;
  error.value = "";
  try {
    await props.port.cancelQueued(state.value.itemId);
    state.value = { ...state.value, status: "withdrawn" };
    requestBody.value = undefined;
    void refresh();
  } catch (e) {
    error.value = reason(e);
  } finally {
    busy.value = false;
  }
}

onMounted(() => { void refresh(); });
</script>

<template>
  <div v-if="state" class="native-surface surface-kit" data-surface="" :aria-busy="busy">
    <div class="xv-stack" style="gap:16px">
      <strong v-if="spec.title" class="rich-title" style="font-size:1.1em">{{ spec.title }}</strong>
      <SurfaceView
        :runtime="runtime"
        :values="values"
        :disabled="!state || busy || sealed"
        :inputs="true"
        :action-disabled="!valid"
        :on-action="(id) => send(id)"
        @change="(key, val) => { values[key] = val; }"
      />
      <div v-if="error || loadError" class="xv-t" role="alert" style="color:var(--err)">{{ error || loadError }}</div>
      <div v-if="sealed" class="xv-row" style="justify-content:space-between">
        <span class="xv-t" style="color:var(--muted);font-size:14px">{{ state.status === "withdrawn" ? t("chat.withdrawn") : t("chat.submitted") }}</span>
        <button v-if="state.canWithdraw" type="button" class="act act-subtle" data-action="queue.cancel" :data-target="state.itemId" :disabled="busy || undefined" @click="withdraw()">{{ t("chat.take_it_back") }}</button>
      </div>
      <div v-else class="xv-row" style="gap:8px">
        <button type="button" class="act" :class="delivery === 'queue' ? 'act-light' : 'act-subtle'" data-action="surface.delivery" data-value="queue" :disabled="busy || undefined" @click="delivery = 'queue'">{{ t("common.queued") }}</button>
        <button type="button" class="act" :class="delivery === 'steer' ? 'act-light' : 'act-subtle'" data-action="surface.delivery" data-value="steer" :disabled="busy || undefined" @click="delivery = 'steer'">{{ t("chat.steer_current_task") }}</button>
      </div>
    </div>
  </div>
  <div v-else class="surface-kit">
    <div class="xv-stack" style="gap:8px">
      <strong v-if="spec.title" class="rich-title" style="font-size:1.1em">{{ spec.title }}</strong>
      <div v-if="loadError" class="xv-stack" style="gap:8px">
        <span class="xv-t" role="alert" style="color:var(--err)">{{ loadError }}</span>
        <button type="button" class="act act-subtle" data-action="surface.refresh" @click="refresh()">{{ t("common.retry") }}</button>
      </div>
    </div>
  </div>
</template>
