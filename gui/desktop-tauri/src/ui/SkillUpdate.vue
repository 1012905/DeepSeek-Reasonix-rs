<script setup lang="ts">
import { onMounted, ref } from "vue";
import { t } from "../i18n";
import { reason } from "../i18n/kernel";
import type { AgentPort, SkillUpdateChange, SkillUpdatePlan } from "../port/port";
import { HttpError } from "../port/http_error";
import StudioIcon from "./StudioIcon.vue";

const STALE = "skills.update_plan_stale";
const ICON: Record<SkillUpdateChange["kind"], "plus" | "edit" | "trash"> = { added: "plus", changed: "edit", removed: "trash" };

const props = defineProps<{ port: AgentPort; name: string; onClose: () => void; onDone: () => void }>();

const plan = ref<SkillUpdatePlan | null>(null);
const error = ref("");
const stale = ref(false);
const busy = ref(false);
const opened = ref<Set<string>>(new Set());
const sureTruncated = ref(false);
const sureOverwrite = ref(false);

const load = () => {
  plan.value = null;
  error.value = "";
  stale.value = false;
  opened.value = new Set();
  sureTruncated.value = false;
  sureOverwrite.value = false;
  props.port.planSkillUpdate(props.name).then((p) => { plan.value = p; }).catch((e) => { error.value = reason(e); });
};

onMounted(load);

const onToggle = (path: string, open: boolean) => {
  if (open) opened.value = new Set(opened.value).add(path);
};

const apply = async () => {
  if (!plan.value) return;
  busy.value = true;
  error.value = "";
  try {
    await props.port.applySkillUpdate(plan.value.name, plan.value.planId, sureOverwrite.value);
    props.onDone();
  } catch (e) {
    stale.value = e instanceof HttpError && e.reason?.code === STALE;
    error.value = reason(e);
  } finally {
    busy.value = false;
  }
};
</script>

<template>
  <div v-if="error && !plan" class="skupd mkt addpkg">
    <div class="why" role="alert">{{ error }}</div>
    <div class="acts">
      <button class="act" data-action="skills.update-close" @click="onClose">{{ t("common.close") }}</button>
    </div>
  </div>

  <div v-else-if="!plan" class="skupd mkt addpkg" aria-busy="true">
    <div class="why">{{ t("common.loading_whats_new") }}</div>
  </div>

  <div v-else class="skupd mkt addpkg" data-stage="confirm" :aria-busy="busy">
    <div class="find">
      <span class="t">{{
        plan.changes.length > 0
          ? t("ext.update_name_n_change_s", { name: plan.name, n: plan.changes.length })
          : plan.state !== "synced"
            ? t("ext.name_already_matches_its_source", { name: plan.name })
            : t("ext.name_matches_its_source_folder", { name: plan.name })
      }}</span>
      <span class="why">{{ t("ext.source_path_after_the_update", { path: plan.source }) }}</span>
    </div>

    <div v-if="plan.overwritesLocal" class="find" data-lvl="warn">
      <span class="t">{{ t("ext.the_installed_copy_was_edited") }}</span>
      <span class="why">{{ t("ext.the_update_makes_the_copy") }}</span>
      <label class="mkt-seen">
        <input v-model="sureOverwrite" type="checkbox" data-action="skills.update-overwrite" :disabled="busy" />
        {{ t("ext.i_understand_this_overwrites_local") }}
      </label>
    </div>

    <template v-for="group in [
      { key: 'code', items: plan.changes.filter((c) => c.code), lvl: 'high', title: 'ext.these_files_are_not_plain' },
      { key: 'text', items: plan.changes.filter((c) => !c.code), lvl: 'low', title: 'ext.these_files_are_plain_instructions' },
    ]" :key="group.key">
      <section v-if="group.items.length > 0" class="rgrp" :data-lvl="group.lvl">
        <h3>{{ t(group.title) }}</h3>
        <details
          v-for="c in group.items" :key="c.path" class="cand"
          @toggle="(e: Event) => onToggle(c.path, (e.currentTarget as HTMLDetailsElement).open)"
        >
          <summary class="cand-hd">
            <StudioIcon :name="ICON[c.kind]" />
            <span class="nm">{{ c.path }}</span>
            <span class="cand-kind">{{ t(c.kind === 'added' ? 'ext.added' : c.kind === 'removed' ? 'common.delete' : 'ext.changed') }}</span>
          </summary>
          <div v-if="c.truncated" class="why">{{ t("ext.this_file_is_too_large", { path: plan.source }) }}</div>
          <div v-else-if="c.binary" class="why">{{ t("ext.not_a_text_file_so") }}</div>
          <pre v-else class="skupd-diff">
            <template v-if="c.diff"><span
              v-for="(line, i) in c.diff.replace(/\n$/, '').split('\n')" :key="i"
              :data-d="(line.startsWith('---') || line.startsWith('+++')) ? undefined : line[0]"
            >{{ line + '\n' }}</span></template>
            <template v-else>{{ t("ext.no_difference_to_show") }}</template>
          </pre>
        </details>
        <div v-if="group.key === 'code' && plan.changes.filter((c) => c.code && !c.truncated && !c.binary && !opened.has(c.path)).length > 0" class="why">
          {{ t("ext.n_file_s_not_opened", { n: plan.changes.filter((c) => c.code && !c.truncated && !c.binary && !opened.has(c.path)).length }) }}
        </div>
      </section>
    </template>

    <label v-if="plan.changes.filter((c) => c.truncated || c.binary).length > 0" class="mkt-seen">
      <input v-model="sureTruncated" type="checkbox" data-action="skills.update-hidden" :disabled="busy" />
      {{ t("ext.n_file_s_cannot_be", { n: plan.changes.filter((c) => c.truncated || c.binary).length }) }}
    </label>

    <div class="acts">
      <span class="note">{{ t("ext.replaces_the_installed_copy_under") }}</span>
      <button v-if="stale" class="act" data-action="skills.update-reload" :disabled="busy" @click="load">{{ t("ext.review_again") }}</button>
      <button class="act" data-action="skills.update-close" :disabled="busy" @click="onClose">{{ t("common.cancel") }}</button>
      <button
        class="act" data-action="skills.update-apply" data-primary
        :disabled="busy || !(
          (plan.changes.length > 0 || plan.state !== 'synced') &&
          plan.changes.filter((c) => c.code && !c.truncated && !c.binary && !opened.has(c.path)).length === 0 &&
          (plan.changes.filter((c) => c.truncated || c.binary).length === 0 || sureTruncated) &&
          (!plan.overwritesLocal || sureOverwrite)
        )"
        @click="void apply()"
      >{{ t(busy ? "ext.updating" : "ext.update") }}</button>
    </div>
    <div v-if="error" class="why" role="alert">{{ error }}</div>
  </div>
</template>
