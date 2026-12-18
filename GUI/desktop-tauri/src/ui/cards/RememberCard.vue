<script setup lang="ts">
import { ref } from "vue";
import { t } from "../../i18n";
import { reason } from "../../i18n/kernel";
import type { RememberedFact } from "../../state/session";
import NoteCard from "./NoteCard.vue";

const ACTIVATION: Record<string, string> = {
  pinned: "chat.remember_pinned",
  relevant: "chat.remember_relevant",
};

const SCOPE: Record<string, string> = { project: "chat.remember_scope_project", global: "chat.remember_scope_global" };

const props = withDefaults(defineProps<{
  m: RememberedFact;
  forgotten?: boolean;
  /** Absent where no forget is offered, as in a read-only run tab. */
  onForget?: (name: string) => void | Promise<void>;
}>(), { forgotten: false });

const busy = ref(false);
// Why the last forget was refused, in words; "" when it was not refused. The
// sibling memory panel keeps the refusal next to the button rather than
// swallowing it, so the person is left with neither a quiet retry nor a lie.
const failed = ref("");
// The wait is the call's own: a refused forget settles too, so the button goes
// back to "Forget" rather than latching a busy state no answer can clear.
const forget = async () => {
  busy.value = true;
  failed.value = "";
  try {
    await props.onForget?.(props.m.name);
  } catch (e) {
    failed.value = reason(e);
  } finally {
    busy.value = false;
  }
};
</script>

<template>
  <NoteCard
    icon="bookmark"
    :gone="forgotten"
    :lead="t(forgotten ? 'chat.forgotten' : 'chat.remembered')"
    :strong="m.title"
    :meta="forgotten ? `· ${t(SCOPE[m.scope] ?? m.scope)}` : `· ${t(SCOPE[m.scope] ?? m.scope)} · ${t(ACTIVATION[m.activation] ?? m.activation)}`"
  >
    <template v-if="!forgotten && onForget" #action>
      <button class="note-act" data-action="memory.forget" :data-target="m.name" :disabled="busy" @click="forget">
        {{ t(busy ? "chat.forgetting" : "chat.forget") }}
      </button>
    </template>
    <div v-if="failed" class="note-text" role="alert">{{ failed }}</div>
    <div v-if="m.description" class="note-text">{{ m.description }}</div>
  </NoteCard>
</template>
