<script setup lang="ts">
import { computed } from "vue";
import type { DeliveredFile } from "../../port/workspace";
import type { ReplyActions } from "../cards/SayCard.vue";
import DeliveryEntry from "./DeliveryEntry.vue";
import { t } from "../../i18n";

const props = defineProps<{ files: DeliveredFile[]; reply?: ReplyActions }>();

const counts = computed(() => {
  const m = new Map<string, number>();
  for (const file of props.files) {
    const name = file.path.split("/").at(-1)!;
    m.set(name, (m.get(name) ?? 0) + 1);
  }
  return m;
});
</script>

<template>
  <div class="delivery-files" :aria-label="t('chat.delivered_files')">
    <div class="delivery-grid" :data-single="props.files.length === 1 ? '' : undefined">
      <DeliveryEntry
        v-for="file in props.files"
        :key="JSON.stringify([file.root, file.path])"
        :file="file"
        :reply="props.reply"
        :show-location="(counts.get(file.path.split('/').at(-1)!) ?? 0) > 1"
      />
    </div>
  </div>
</template>
