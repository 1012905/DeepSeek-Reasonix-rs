<script setup lang="ts">
import { t } from "../i18n";
import StudioIcon from "./StudioIcon.vue";
import type { HubPort } from "../port/hub";

const props = defineProps<{
  root: string;
  position: number;
  total: number;
  hub: HubPort;
  reload: () => Promise<void>;
  dismiss: () => void;
  onError: (e: unknown) => void;
}>();

const move = async (direction: -1 | 1) => {
  props.dismiss();
  try {
    await props.hub.moveWorkspace(props.root, direction);
    await props.reload();
  } catch (e) {
    props.onError(e);
  }
};
</script>

<template>
  <div class="session-pop-group">
    <button
      v-for="direction in ([-1, 1] as const)"
      :key="direction"
      role="menuitem"
      data-action="workspace.move"
      :data-target="root"
      :data-value="direction"
      :disabled="position < 0 || position + direction < 0 || position + direction >= total"
      @click="void move(direction)"
    >
      <StudioIcon name="arrow" :data-flip="direction === 1 ? '' : undefined" />
      <span>{{ t(direction === -1 ? 'common.move_up' : 'common.move_down') }}</span>
    </button>
  </div>
</template>
