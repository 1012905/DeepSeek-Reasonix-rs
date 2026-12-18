<script setup lang="ts">
import type { JobEntry } from "../port/port";

defineProps<{
  jobs: JobEntry[];
  onCancel?: (id: string) => Promise<void>;
  onClear?: (ids: string[]) => void;
  onView?: (id: string) => void;
}>();
</script>

<template>
  <ul class="job-deck">
    <li v-for="job in jobs" :key="job.id">
      <button v-if="onView" type="button" @click="onView(job.id)">{{ job.id }}</button>
      <button v-if="onCancel && job.status === 'running'" type="button" @click="onCancel(job.id)">cancel</button>
    </li>
  </ul>
</template>
