<script setup lang="ts">
import { computed, defineComponent, ref, watch, type VNodeChild } from "vue";
import type { SettingsProps } from "../../SettingsProps";
import type { CapabilityScope } from "../../../port/port";
import { t } from "../../../i18n";
import { MODS_SHOWN } from "../../modsgate";
import { useRuntimeReload } from "../../RuntimeReload";
import SectionCard from "../../SectionCard.vue";
import Group from "../../Group.vue";
import StudioIcon from "../../StudioIcon.vue";
import ExtMarket from "../parts/ext-market.vue";
import ExtPlugins from "../parts/ext-plugins.vue";
import ExtMcp from "../parts/ext-mcp.vue";
import ExtSkills from "../parts/ext-skills.vue";
import ExtMods from "../parts/ext-mods.vue";
import { ScopeRow, ScopePill, ScopeAway } from "../../CapabilityScope";

const props = defineProps<{ settingsProps: SettingsProps }>();

const home = computed(() => props.settingsProps.networkPort ?? props.settingsProps.port);
const canProject = computed(() => !!props.settingsProps.status?.workspaceRoot);
const { action: reloadAction, note: reloadNote } = useRuntimeReload(() => props.settingsProps.port, props.settingsProps.onChanged);

const scope = ref<CapabilityScope | null>(null);
const scopes = ref<CapabilityScope[]>([]);

async function loadScopes() {
  try {
    const [here, all] = await Promise.all([
      props.settingsProps.port.capabilityScope(),
      props.settingsProps.port.capabilityScopes(),
    ]);
    scope.value = here;
    scopes.value = all;
  } catch {
    scope.value = null;
    scopes.value = [];
  }
}

watch(() => props.settingsProps.port, loadScopes, { immediate: true });

async function setScopeAt(root: string) {
  if (!root) {
    await loadScopes();
    return;
  }
  const found = scopes.value.find((sc) => sc.root === root);
  if (found) scope.value = found;
  await loadScopes();
}

const root = computed(() => scope.value?.root ?? "");

const Content = defineComponent({
  props: ["value"],
  setup(p) { return () => p.value as VNodeChild; },
});
</script>

<template>
  <SectionCard :title="t('ext.community_market')">
    <Group id="market" :title="t('ext.community_market')" :hint="t('ext.skills_plugins_mcp_servers_and')">
      <ExtMarket
        :port="settingsProps.port"
        :on-installed="settingsProps.onChanged"
        :on-sign-in="settingsProps.onChanged"
      />
    </Group>
  </SectionCard>

  <SectionCard :title="t('settings.plugin_packages')">
    <Group id="plugins" :title="t('settings.plugin_packages')" :hint="t('settings.one_package_can_bring_skills')">
      <ExtPlugins :port="settingsProps.port" :on-changed="settingsProps.onChanged" />
    </Group>
  </SectionCard>

  <SectionCard :title="t('ext.external_services')">
    <ScopeRow v-if="scope" :scope="scope" :scopes="scopes" :on-pick="setScopeAt" />
    <ScopeAway v-if="scope && !scope.current" :scope="scope" :on-back="() => setScopeAt('')" />

    <Group id="mcp" :title="t('ext.external_services')" :hint="t('settings.mcp_services_you_connected_yourself')">
      <span v-if="scope && !scope.current" class="ext-scope">
        <ScopePill :scope="scope" :scopes="scopes" :on-pick="setScopeAt" />
      </span>
      <ExtMcp :port="settingsProps.port" :can-project="canProject" />
    </Group>
    <Group id="skills" :title="t('settings.skills')" :hint="t('settings.skills_from_the_working_directory')">
      <ExtSkills :port="settingsProps.port" :root="root" :on-changed="settingsProps.onChanged" />
    </Group>
    <div class="ext-foot" role="note">
      <StudioIcon name="refresh" />
      <span>{{ t("settings.changes_apply_from_the_next_turn") }}</span>
      <Content :value="reloadAction" />
    </div>
    <Content :value="reloadNote" />
  </SectionCard>

  <SectionCard v-if="MODS_SHOWN" :title="t('ext.run_claude_code_mods')">
    <Group id="mods" :title="t('ext.run_claude_code_mods')" :hint="t('ext.a_mod_in_a_package')">
      <ExtMods :port="home" />
    </Group>
  </SectionCard>
</template>
