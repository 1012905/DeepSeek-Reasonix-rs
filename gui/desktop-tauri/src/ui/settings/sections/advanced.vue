<script setup lang="ts">
import { t } from "../../../i18n";
import type { SettingsProps } from "../../SettingsProps";
import Group from "../../Group.vue";
import { ELSEWHERE } from "../../prefsnav";

// What used to be a config-file-only knob and has no screen yet. The list is
// declared, not derived: it names what is known to be missing, so the page says
// where those things live now instead of drawing an empty section for them.
const previousApp = t("settings.previous_desktop_app");

defineProps<{ settingsProps: SettingsProps }>();
</script>

<template>
  <Group id="elsewhere" :title="t('settings.not_in_this_version_yet')" :hint="t('settings.the_items_below_have_no')">
    <div v-for="item in ELSEWHERE" :key="item" class="lrow">
      <span class="ds">{{ item }}</span>
      <span class="sc">{{ previousApp }}</span>
    </div>
  </Group>
</template>
