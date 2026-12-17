<script setup lang="ts">
import { ref } from "vue";
import { t } from "../../i18n";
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
// The wait is the call's own: a refused forget settles too, so the button goes
// back to "Forget" rather than latching a busy state no answer can clear.
const forget = async () => {
  busy.value = true;
  try {
    await props.onForget?.(props.m.name);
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
    <div v-if="m.description" class="note-text">{{ m.description }}</div>
  </NoteCard>
</template>
