<script setup lang="ts">
import { t } from "../../../i18n";
import type { SettingsProps } from "../../SettingsProps";
import Group from "../../Group.vue";
import SectionCard from "../../SectionCard.vue";
import { declarePage } from "./nesting";
import VersionsSection from "./versions.vue";

// Who this window is signed in as, what is running, and who to thank. The
// version and about cards come from ./versions, the section folded here, so the
// anchors this page's index promises are drawn by that file and not a copy.
defineProps<{ settingsProps: SettingsProps }>();
declarePage("account");
</script>

<template>
  <SectionCard :title="t('settings.account')">
    <Group id="account" :title="t('settings.account')" :hint="t('settings.account_hint')">
      <p class="acct-note">{{ t("settings.used_for_posting_to_the") }}</p>
    </Group>
  </SectionCard>

  <VersionsSection :settings-props="settingsProps" />
</template>
