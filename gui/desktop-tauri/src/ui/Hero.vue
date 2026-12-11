<script setup lang="ts">
import { t } from "../i18n";
import { SymbolMark } from "./RMark.vue";
import StudioIcon from "./StudioIcon.vue";

const props = defineProps<{
  needsProject: boolean;
  onOpen: () => void;
  onKeep: () => void;
  onSuggest?: (text: string) => void;
}>();
</script>

<template>
  <div class="hero">
    <SymbolMark />
    <p class="t">{{ needsProject ? t("chat.open_a_project_first") : t("chat.describe_the_task_reasonix_takes") }}</p>
    <p class="s">{{ needsProject ? t("chat.reading_code_running_tests_and") : t("chat.it_can_read_code_research") }}</p>
    <div v-if="needsProject" class="herogo">
      <button class="pick" type="button" data-action="workspace.add" @click="onOpen()">{{ t("chat.open_a_project") }}</button>
      <button class="stay" type="button" @click="onKeep()">{{ t("chat.stay_where_i_am") }}</button>
    </div>
    <div v-else-if="onSuggest" class="herostart">
      <button
        v-for="text in [t('chat.starter_explain_the_project'), t('chat.starter_find_the_regression'), t('chat.starter_write_tests')]"
        :key="text"
        type="button"
        data-action="hero.suggest"
        @click="onSuggest(text)"
      >{{ text }}</button>
    </div>
  </div>
</template>
