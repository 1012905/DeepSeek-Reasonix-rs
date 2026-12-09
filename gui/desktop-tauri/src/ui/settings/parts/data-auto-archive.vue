<script setup lang="ts">
import { ref, watch } from "vue";
import { t } from "../../../i18n";
import { reason } from "../../../i18n/kernel";
import type { AgentPort } from "../../../port/port";
import type { AutoArchiveSettings } from "../../../port/boundary";
import SettingRow from "../../SettingRow.vue";
import Switch from "../../Switch.vue";

// Archiving hides a conversation from the everyday list and nothing else, so the
// switch ships off and the number only matters once it is on.
const LIMIT = 3650;

const props = defineProps<{ port: AgentPort }>();

const state = ref<AutoArchiveSettings | null>(null);
// The last read failed. The row stays editable with a local fallback rather
// than locking every control until the next successful read lands.
const failed = ref(false);
const days = ref("");
const busy = ref(false);
const error = ref("");

const adopt = (s: AutoArchiveSettings) => {
  state.value = s;
  failed.value = false;
  days.value = String(s.days);
};

const read = () => {
  let live = true;
  busy.value = true;
  error.value = "";
  props.port.autoArchive()
    .then((s) => { if (live) adopt(s); })
    .catch((e: unknown) => {
      if (!live) return;
      failed.value = true;
      error.value = reason(e);
    })
    .finally(() => { if (live) busy.value = false; });
  return () => { live = false; };
};

watch(() => props.port, read, { immediate: true });

async function save(enabled: boolean, n: number): Promise<void> {
  busy.value = true;
  error.value = "";
  try {
    adopt(await props.port.saveAutoArchive({ enabled, days: n }));
  } catch (e) {
    error.value = reason(e);
  } finally {
    busy.value = false;
  }
}

// The field holds digits only; a blank or out-of-range number is refused here
// rather than sent.
function parseDays(): { ok: true; n: number } | { ok: false } {
  const raw = days.value.trim();
  if (raw === "") return { ok: false };
  const n = Number(raw);
  if (!Number.isInteger(n) || n < 1 || n > LIMIT) return { ok: false };
  return { ok: true, n };
}

function invalid(): void {
  error.value = t("common.enter_a_whole_number_from_2", { n: LIMIT });
}

// A number outside the range is refused here rather than sent: the kernel would
// answer with a refusal, and the field would already have lost what was typed.
// The typed value stays on screen rather than being silently put back to the
// server's old number.
function commit(): void {
  const held = state.value;
  if (!held) return;
  const parsed = parseDays();
  if (!parsed.ok) {
    invalid();
    return;
  }
  error.value = "";
  if (parsed.n !== held.days) void save(held.enabled, parsed.n);
}

// Flipping the switch saves whatever the field holds right now. A blank or
// invalid field is refused with a visible reason; the stale server number is
// never pushed back out to the kernel in its place.
const toggle = () => {
  if (busy.value) return;
  const parsed = parseDays();
  if (!parsed.ok) {
    invalid();
    return;
  }
  const enabled = !(state.value?.enabled ?? false);
  void save(enabled, parsed.n);
};

const digits = (e: Event) => { days.value = (e.target as HTMLInputElement).value.replace(/\D/g, ""); };
const enter = (e: KeyboardEvent) => { if (e.key === "Enter") (e.target as HTMLInputElement).blur(); };
</script>

<template>
  <SettingRow
    id="auto-archive"
    :title="t('data.auto_archive_inactive_conversations')"
    :desc="t('settings.days_before_archiving')"
    :more="t('data.archiving_only_moves_a_conversation')"
  >
    <span class="unit-field">
      <input
        type="text"
        inputmode="numeric"
        :aria-label="t('data.idle_days')"
        data-action-change="auto-archive.days"
        :value="days"
        :disabled="busy"
        @input="digits"
        @blur="commit"
        @keydown="enter"
      />
      <i>{{ t("data.days") }}</i>
    </span>
    <Switch
      data-action="auto-archive.enabled"
      :on="!!state?.enabled"
      :busy="busy"
      :label="t('data.archive_conversations_left_idle')"
      :on-click="toggle"
    />
  </SettingRow>
  <div v-if="error" class="why" role="alert">
    {{ error }}
    <span v-if="failed" class="acts">
      <button type="button" class="act" data-action="auto-archive.retry" @click="read">{{ t("common.retry") }}</button>
    </span>
  </div>
  <div v-else-if="!state" class="empty">{{ t("data.could_not_read_the_auto") }}</div>
</template>
