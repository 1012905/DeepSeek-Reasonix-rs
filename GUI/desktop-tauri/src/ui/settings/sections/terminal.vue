<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { t } from "../../../i18n";
import { reason } from "../../../i18n/kernel";
import { host, type TuiPathInfo } from "../../../port/host";
import type { SettingsProps } from "../../SettingsProps";
import SectionCard from "../../SectionCard.vue";
import Group from "../../Group.vue";
import Switch from "../../Switch.vue";
import StudioIcon from "../../StudioIcon.vue";
import CopyButton from "../../CopyButton.vue";
import terminalShot from "../../../assets/rikkatui-terminal.png";

defineProps<{ settingsProps: SettingsProps }>();

const info = ref<TuiPathInfo | null>(null);
const busy = ref(false);
const failed = ref("");

const stateKey = computed(() => {
  const now = info.value;
  if (now?.scope === "system") return "terminal.path_on_system";
  if (now?.scope === "user") return "terminal.path_on_user";
  return "terminal.path_off";
});

onMounted(() => {
  host().tuiPath().then(
    (value) => { info.value = value; },
    (e) => { failed.value = t("terminal.path_unreadable", { why: reason(e) }); },
  );
});

// The shell owns PATH: the page only asks it for the new state and shows the
// answer, so what the switch reads is never ahead of the machine.
const WHY: Record<string, string> = { "access-denied": "terminal.path_needs_admin" };

async function togglePath() {
  const now = info.value;
  if (!now?.supported || busy.value) return;
  busy.value = true;
  failed.value = "";
  try {
    info.value = await host().setTuiPath(!now.on);
  } catch (e) {
    const why = reason(e);
    const said = WHY[why];
    failed.value = t("terminal.path_failed", { why: said ? t(said) : why });
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <SectionCard :title="t('terminal.intro_card')" :hint="t('terminal.tagline')">
    <Group id="rikkatui" :title="t('terminal.intro_title')" :hint="t('terminal.intro_body')">
      <figure class="tui-shot">
        <img :src="terminalShot" :alt="t('terminal.shot_alt')" draggable="false" />
      </figure>

      <div class="tui-feats">
        <div class="tui-feat">
          <span class="tui-feat-mark" aria-hidden="true"><StudioIcon name="keyboard" /></span>
          <span class="tui-feat-text">
            <b>{{ t("terminal.feat_keys") }}</b>
            <span>{{ t("terminal.feat_keys_desc") }}</span>
          </span>
        </div>
        <div class="tui-feat">
          <span class="tui-feat-mark" aria-hidden="true"><StudioIcon name="layers" /></span>
          <span class="tui-feat-text">
            <b>{{ t("terminal.feat_same") }}</b>
            <span>{{ t("terminal.feat_same_desc") }}</span>
          </span>
        </div>
        <div class="tui-feat">
          <span class="tui-feat-mark" aria-hidden="true"><StudioIcon name="package" /></span>
          <span class="tui-feat-text">
            <b>{{ t("terminal.feat_bundled") }}</b>
            <span>{{ t("terminal.feat_bundled_desc") }}</span>
          </span>
        </div>
      </div>

      <div class="tui-cmd">
        <span class="tui-cmd-mark" aria-hidden="true"><StudioIcon name="terminal" /></span>
        <span class="tui-cmd-text">
          <span>{{ t("terminal.cmd_prefix") }}</span>
          <kbd>rstui</kbd>
          <span>{{ t("terminal.cmd_suffix") }}</span>
        </span>
        <CopyButton text="rstui" :label="t('terminal.copy_command')" class-name="tui-copy" />
      </div>
    </Group>
  </SectionCard>

  <SectionCard :title="t('terminal.path_card')" :hint="t('terminal.path_card_hint')">
    <Group id="rikkatui-path" :title="t('terminal.path_title')" :hint="t('terminal.path_desc')">
      <p v-if="!info && failed" class="note tui-failed" role="alert">{{ failed }}</p>
      <p v-else-if="!info" class="note" role="status">{{ t("terminal.path_loading") }}</p>
      <p v-else-if="!info.supported" class="note" role="status">{{ t("terminal.path_unsupported") }}</p>
      <template v-else>
        <div class="srow tui-pathrow">
          <div class="srow-meta">
            <span class="srow-name tui-dirline">
              <code>{{ info.dir }}</code>
              <CopyButton :text="info.dir" icon-only show-feedback :label="t('terminal.path_copy_dir')" />
            </span>
            <span class="srow-desc tui-state" role="status">
              <i class="tui-dot" :data-on="info.on ? '' : undefined" aria-hidden="true" />
              {{ t(stateKey) }}
            </span>
          </div>
          <div class="srow-ctl">
            <Switch
              data-action="terminal.path"
              :data-value="info.on ? 'on' : 'off'"
              :on="info.on"
              :busy="busy"
              :label="t('terminal.path_title')"
              :on-click="togglePath"
            />
          </div>
        </div>
        <p v-if="failed" class="note tui-failed" role="alert">{{ failed }}</p>
        <p v-else class="note">{{ t("terminal.path_note") }}</p>
      </template>
    </Group>
  </SectionCard>
</template>