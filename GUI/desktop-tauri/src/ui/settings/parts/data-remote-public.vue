<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { t } from "../../../i18n";
import { reason } from "../../../i18n/kernel";
import type { HubPort } from "../../../port/hub";
import type { ShareAddress, ShareStatus } from "../../../port/share";
import Group from "../../Group.vue";

// How a phone on another network gets to this computer, as the kernel itself
// answers: the tailnet among the share's addresses, and the relay's state. The
// door's switch is the phone block's, so this card reads and never writes.
const props = defineProps<{ hub: HubPort; onError: (e: unknown) => void }>();

const st = ref<ShareStatus | null>(null);
const error = ref("");

async function read(): Promise<void> {
  try {
    st.value = await props.hub.shareStatus();
    error.value = "";
  } catch (e) {
    st.value = null;
    error.value = reason(e);
  }
}

watch(() => props.hub, () => { void read(); }, { immediate: true });

// The kernel lists private addresses only and never marks one public, so the
// tailnet entry is the sole address a phone reaches from elsewhere.
const beyond = computed<ShareAddress[]>(() => (st.value?.addresses ?? []).filter((a) => a.kind === "tailnet"));
const beyondSaid = computed(() => (beyond.value.length > 0
  ? t("remote.tailnet_addresses", { list: beyond.value.map((a) => a.ip).join(" · ") })
  : t("remote.no_tailnet_address")));

const remoteOnline = computed(() => st.value?.cloudRemote.online === true);
const cloudCount = computed(() => st.value?.cloudDevices.length ?? 0);
</script>

<template>
  <Group v-if="st || error" id="public-door" :title="t('remote.reach_beyond')" :hint="t('remote.reach_beyond_hint')">
    <p v-if="error" class="why" role="alert">{{ error }}</p>
    <template v-else-if="st">
      <p class="rmthint" data-action="share.remote">{{ remoteOnline ? t("remote.relay_carries_this") : t("remote.relay_not_carrying") }}</p>
      <p class="rmthint" data-action="share.beyond">{{ beyondSaid }}</p>
      <p v-if="cloudCount > 0" class="rmthint">{{ t("remote.cloud_devices_now", { n: cloudCount }) }}</p>
    </template>
  </Group>
</template>
