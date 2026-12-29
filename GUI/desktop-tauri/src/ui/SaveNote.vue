<script lang="ts">
export interface SaveNoteState {
  // The refusal itself: this component turns it into warn or error, so no call site can assert one.
  error: unknown;
}
</script>

<script setup lang="ts">
import { computed } from "vue";
import { t } from "../i18n";
import { reason, savedNotApplied } from "../i18n/kernel";

/** The outcome of a refused or half-applied settings save: warn when it was written but not yet in effect, error otherwise. */
const props = defineProps<{ note: SaveNoteState | null }>();
const unapplied = computed(() => savedNotApplied(props.note?.error));
const text = computed(() => reason(props.note?.error));
</script>

<template>
  <div v-if="note" class="find" :data-lvl="unapplied ? 'warn' : 'err'" :role="unapplied ? 'status' : 'alert'">
    <span class="t">{{ t(unapplied ? "common.saved_not_applied_yet" : "common.that_did_not_go_through") }}</span>
    <span class="why">{{ text }}</span>
  </div>
</template>