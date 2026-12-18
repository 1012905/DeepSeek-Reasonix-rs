<script setup lang="ts">
import { computed } from "vue";
import { t } from "../i18n";
import { useUpdateAvailable, useUpdateReady } from "../state/updatewatch";
import StudioIcon from "./StudioIcon.vue";

defineProps<{ onOpen: () => void }>();

const available = useUpdateAvailable();
const ready = useUpdateReady();
const version = computed(() => ready.value || available.value);
</script>

<template>
  <button v-if="version" class="studio-update" data-action="update.open" type="button" @click="onOpen()">
    <span aria-hidden="true"><StudioIcon name="download" /></span>
    <b>{{ t(ready ? "about.version_v_is_downloaded_short" : "about.version_v_is_available_short", { v: version }) }}</b>
  </button>
</template>
