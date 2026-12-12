<script setup lang="ts">
import { computed } from "vue";
import { t } from "../i18n";
import StudioIcon from "./StudioIcon.vue";
import { chord } from "./keys";
import { useFolded } from "./usefold";

const props = defineProps<{
  rail: boolean;
  onRail: () => void;
}>();

const drawer = useFolded("scene");
const phone = useFolded("phone");

const hidden = computed(() => !drawer.value && props.rail);
const label = computed(() =>
  phone.value
    ? t("app.session_list")
    : props.rail
      ? t("common.collapse_the_workspace_rail")
      : t("app.show_the_workspace_rail"),
);
const title = computed(() =>
  phone.value
    ? label.value
    : `${props.rail ? t("session.collapse_sidebar") : t("session.expand_sidebar")} ${chord("B")}`,
);
</script>

<template>
  <button
    v-if="!hidden"
    class="studio-menu"
    data-action="chrome.rail"
    :aria-pressed="rail"
    :aria-label="label"
    :title="title"
    @click="onRail()"
  >
    <StudioIcon :name="phone ? 'menu' : 'panel'" />
  </button>
</template>
