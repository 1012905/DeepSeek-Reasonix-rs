<script setup lang="ts">
import { nextTick, ref, useId, watch } from "vue";
import { Teleport } from "vue";
import type { AgentPort } from "../port/port";
import { t } from "../i18n";
import Persona from "./Persona.vue";
import StudioIcon from "./StudioIcon.vue";
import { useSettingsLeaveGuard } from "./SettingsLeave";
import { useModalFocus } from "./useModalFocus";

const props = defineProps<{
  port: AgentPort;
  onClose: () => void;
}>();

const dirty = ref(false);
const busy = ref(false);
const confirmLeave = ref<null | { leave: () => void }>(null);
const confirmSheet = ref<HTMLElement | null>(null);
const confirmTitleId = useId();
const keep = ref<HTMLButtonElement | null>(null);

useModalFocus(confirmSheet, () => !!confirmLeave.value);

// The same rule as the preset page's confirm, which this dialog copies control for
// control: the way out leads the keyboard, so Enter never loses a draft by reflex.
watch(confirmLeave, (next) => {
  if (next) void nextTick(() => keep.value?.focus());
});

useSettingsLeaveGuard((leave) => {
  if (busy.value) return;
  if (!dirty.value) { leave(); return; }
  confirmLeave.value = { leave };
});

function requestLeave(proceed: () => void) {
  if (busy.value) return;
  if (!dirty.value) { proceed(); return; }
  confirmLeave.value = { leave: proceed };
}

function keepEditing() {
  confirmLeave.value = null;
}
</script>

<template>
  <div class="preset-page" @keydown.escape.prevent.stop="requestLeave(onClose)">
    <header class="preset-page-heading">
      <button type="button" class="preset-back" data-action="agent-preset.leave" @click="requestLeave(onClose)">
        <StudioIcon name="chevron" />{{ t("persona.back_to_presets") }}
      </button>
      <h2>{{ t("persona.everyday_partner_persona") }}</h2>
      <p>{{ t("persona.edit_user_configuration_saved_separately") }}</p>
    </header>
    <div class="preset-page-content">
      <Persona :port="port" :on-dirty-change="(d) => { dirty = d; }" :on-busy-change="(b) => { busy = b; }" :on-saved="onClose" />
    </div>
    <footer class="preset-page-footer">
      <p>{{ t("persona.applies_to_new_conversations_and") }}</p>
      <button type="button" class="btn" data-action="agent-preset.leave" @click="requestLeave(onClose)">
        {{ t("common.back") }}
      </button>
    </footer>
  </div>

  <Teleport v-if="confirmLeave" to="body">
    <div class="preset-confirm-veil">
      <div ref="confirmSheet" class="preset-confirm" role="alertdialog" aria-modal="true"
        :aria-labelledby="confirmTitleId" tabindex="-1">
        <header>
          <h3 :id="confirmTitleId">{{ t("persona.discard_unsaved_changes") }}</h3>
          <button type="button" class="pc-x" data-action="agent-preset.leave-cancel"
            :aria-label="t('common.close')" @click="keepEditing">
            <StudioIcon name="close" />
          </button>
        </header>
        <div class="pc-body">
          <p>{{ t("common.they_will_be_lost_if") }}</p>
        </div>
        <div class="preset-confirm-actions">
          <button class="btn" data-danger="" data-action="agent-preset.leave-discard"
            @click="() => { const l = confirmLeave?.leave; confirmLeave = null; l?.(); }">
            {{ t("persona.discard_changes") }}
          </button>
          <button ref="keep" class="btn" data-primary="" data-action="agent-preset.leave-cancel" @click="keepEditing">
            {{ t("persona.keep_editing") }}
          </button>
        </div>
      </div>
    </div>
  </Teleport>
</template>
