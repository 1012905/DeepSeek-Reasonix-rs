<script setup lang="ts">
import { computed, reactive, ref } from "vue";
import { t } from "../../../i18n";
import { reason } from "../../../i18n/kernel";
import type { Item } from "../../../state/session";
import type { SurfaceSpec } from "../spec";
import { createSurfaceRuntime } from "./runtime";
import SurfaceView from "./SurfaceView.vue";

const props = defineProps<{
  item: Extract<Item, { t: "ask" }>;
  spec: SurfaceSpec;
  onAnswer: (itemId: string, id: string, answers: { questionId: string; selected: string[]; value?: Record<string, unknown> }[]) => Promise<void>;
}>();

const restoredBase = props.item.answered !== undefined ? (props.item.surfaceValues ?? {}) : undefined;
const runtime = createSurfaceRuntime(props.spec.body, restoredBase);
const values = reactive<Record<string, unknown>>({ ...runtime.values });

function answers() {
  for (const [k, v] of Object.entries(values)) runtime.values[k] = v;
  return runtime.answers();
}

const valid = computed(() => answers().valid);

const busy = ref(false);
const error = ref("");
const sealed = computed(() => props.item.answered !== undefined);

async function send(dismiss = false) {
  if (busy.value || sealed.value) return;
  busy.value = true;
  error.value = "";
  try {
    const ans = answers();
    await props.onAnswer(
      props.item.id,
      props.item.ask.id,
      dismiss ? [] : [{ questionId: props.item.ask.questions[0].id, selected: [], value: ans.values }],
    );
  } catch (e) {
    error.value = reason(e);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div
    class="native-surface surface-kit"
    data-surface=""
    :data-sealed="sealed ? '' : undefined"
    :aria-busy="busy"
  >
    <div class="xv-stack" style="gap:16px">
      <strong v-if="spec.title" class="rich-title" style="font-size:1.1em">{{ spec.title }}</strong>
      <SurfaceView
        v-if="!item.answeredElsewhere"
        :runtime="runtime"
        :disabled="sealed || busy"
        :inputs="true"
        :values="values"
        @change="(key, val) => { values[key] = val; }"
      />
      <div v-if="error" class="xv-t" role="alert" style="color:var(--err)">{{ error }}</div>
      <span v-if="sealed" class="xv-t" style="color:var(--muted);font-size:14px">
        {{ item.answeredElsewhere ? t("chat.handled_in_another_window_refer") : item.surfaceValues ? t("chat.submitted") : t("common.no_selection") }}
      </span>
      <div v-else class="xv-row" style="justify-content:flex-end;gap:8px">
        <button type="button" class="act act-subtle" data-action="ask.answer" data-value="none" :disabled="busy || undefined" @click="send(true)">{{ t("chat.skip_for_now") }}</button>
        <button type="button" class="act act-filled" data-action="ask.answer" data-value="chosen" :disabled="!valid || busy || undefined" @click="send()">{{ busy ? t("common.submitting") : t("chat.submit") }}</button>
      </div>
    </div>
  </div>
</template>
