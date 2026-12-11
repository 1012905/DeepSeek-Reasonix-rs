<script setup lang="ts">
import type { Item } from "../state/session";

type Task = Extract<Item, { t: "tool" }>;

defineProps<{
  tasks: Task[];
  onStop?: (callId: string) => void;
  onOpen: (id: string) => void;
}>();
</script>

<template>
  <ul class="agent-deck">
    <li v-for="task in tasks" :key="task.id">
      <button type="button" @click="onOpen(task.id)">{{ task.tool.name }}</button>
      <button v-if="onStop && task.running" type="button" @click="onStop(task.tool.id!)">stop</button>
    </li>
  </ul>
</template>
