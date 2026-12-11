<script setup lang="ts">
import { computed, ref } from "vue";
import { t } from "../../../i18n";
import type { RichInputProps } from "./Workspace.vue";
import Workspace from "./Workspace.vue";
import SurfaceKit from "../SurfaceKit.vue";

const props = defineProps<RichInputProps>();

const options = computed(() => props.node.field!.options!);
const selected = computed(() => Array.isArray(props.value) ? props.value as string[] : typeof props.value === "string" ? [props.value] : []);

const search = ref("");
const group = ref("");
const shortlist = ref(false);
const table = ref(false);
const differences = ref(false);
const ascending = ref(false);

const groups = computed(() => [...new Set(options.value.map((o) => o.group).filter((g): g is string => !!g))]);
const comparablePrices = computed(() => new Set(options.value.filter((o) => o.price !== undefined).map((o) => o.currency)).size === 1);

const visible = computed(() => {
  let list = options.value.filter((o) =>
    (!group.value || o.group === group.value) &&
    (!shortlist.value || selected.value.includes(o.value)) &&
    `${o.label} ${o.description ?? ""}`.toLocaleLowerCase().includes(search.value.toLocaleLowerCase()),
  );
  if (ascending.value) list = [...list].sort((a, b) => (a.price ?? Infinity) - (b.price ?? Infinity));
  return list;
});

const facts = computed(() => [...new Set(visible.value.flatMap((o) => o.facts?.map((f) => f.label) ?? []))]);
const priceDiffers = computed(() => new Set(visible.value.map((o) => JSON.stringify([o.currency, o.price]))).size > 1);

function differing(f: string) {
  return new Set(visible.value.map((o) => o.facts?.find((v) => v.label === f)?.value)).size > 1;
}

function select(id: string) {
  if (props.disabled) return;
  if (props.node.field!.type === "choice") {
    props.change(id);
  } else {
    const sel = selected.value;
    props.change(sel.includes(id) ? sel.filter((v) => v !== id) : [...sel, id]);
  }
}

function factValue(option: typeof options.value[0], label: string) {
  return option.facts?.find((v) => v.label === label)?.value ?? "—";
}

function priceStr(option: typeof options.value[0]) {
  return option.price === undefined ? "—" : `${option.currency} ${option.price.toLocaleString()}`;
}
</script>

<template>
  <Workspace :title="node.label" :badge="t('chat.compare_choose')" :subtitle="t('chat.filter_options_compare_the_details')">
    <div class="xv-row" style="justify-content:space-between">
      <input
        class="rich-search"
        style="flex:1 1 200px"
        :aria-label="t('chat.search_options')"
        :placeholder="t('chat.search_options')"
        :value="search"
        data-action="surface.explore"
        @input="search = ($event.target as HTMLInputElement).value"
      />
      <div class="xv-row" style="gap:4px">
        <button type="button" class="act" :class="shortlist ? 'act-light' : 'act-subtle'" data-action="surface.explore" @click="shortlist = !shortlist">{{ t("chat.selected_only") }}</button>
        <button type="button" class="act" :class="table ? 'act-light' : 'act-subtle'" data-action="surface.explore" @click="table = !table">{{ table ? t("chat.card_view") : t("chat.compare_details") }}</button>
        <button v-if="table" type="button" class="act" :class="differences ? 'act-light' : 'act-subtle'" :aria-pressed="differences" data-action="surface.explore" @click="differences = !differences">{{ t("chat.differences_only") }}</button>
        <button v-if="comparablePrices" type="button" class="act" :class="ascending ? 'act-light' : 'act-subtle'" data-action="surface.explore" @click="ascending = !ascending">{{ t("chat.sort_by_price") }}</button>
      </div>
    </div>
    <div class="xv-row" style="gap:4px;flex-wrap:wrap;align-items:center">
      <button type="button" class="act" :class="!group ? 'act-light' : 'act-subtle'" data-action="surface.explore" @click="group = ''">{{ t("chat.all_options") }}</button>
      <button v-for="g in groups" :key="g" type="button" class="act" :class="group === g ? 'act-light' : 'act-subtle'" data-action="surface.explore" @click="group = g">{{ g }}</button>
      <span class="xv-t" style="color:var(--muted);font-size:12px">{{ t("chat.n_selected", { n: selected.length }) }}</span>
    </div>
    <p v-if="!visible.length" role="status" class="xv-t" style="color:var(--muted)">{{ t("chat.no_options_match_these_filters") }}</p>
    <div v-else-if="table" class="rich-table">
      <table :aria-label="node.label">
        <thead>
          <tr>
            <th>{{ t("chat.attribute") }}</th>
            <th v-for="o in visible" :key="o.value">{{ o.label }}</th>
          </tr>
        </thead>
        <tbody>
          <tr v-if="!differences || priceDiffers" :data-different="priceDiffers || undefined">
            <th>{{ t("chat.price") }}</th>
            <td v-for="o in visible" :key="o.value">{{ priceStr(o) }}</td>
          </tr>
          <tr v-for="f in facts.filter((f) => !differences || differing(f))" :key="f" :data-different="differing(f) || undefined">
            <th>{{ f }}</th>
            <td v-for="o in visible" :key="o.value">{{ factValue(o, f) }}</td>
          </tr>
          <tr>
            <th>{{ t("chat.select") }}</th>
            <td v-for="o in visible" :key="o.value">
              <button
                type="button"
                class="act"
                :class="selected.includes(o.value) ? 'act-light' : 'act-filled'"
                :disabled="disabled || undefined"
                :aria-pressed="selected.includes(o.value)"
                :aria-label="t('chat.select_name', { name: o.label })"
                data-action="surface.edit"
                :data-target="node.key"
                @click="select(o.value)"
              >{{ selected.includes(o.value) ? t("chat.selected") : t("chat.select") }}</button>
            </td>
          </tr>
        </tbody>
      </table>
    </div>
    <div v-else class="rich-products">
      <div
        v-for="o in visible"
        :key="o.value"
        class="rich-product"
        :data-selected="selected.includes(o.value) ? '' : undefined"
      >
        <div class="xv-stack" style="height:100%;gap:12px">
          <div class="xv-row" style="justify-content:space-between">
            <span v-if="o.group" class="rich-badge rich-badge-gray">{{ o.group }}</span>
            <span v-if="selected.includes(o.value)" class="rich-badge rich-badge-teal">{{ t("chat.selected") }}</span>
          </div>
          <strong class="rich-product-title">{{ o.label }}</strong>
          <span v-if="o.price !== undefined" class="rich-product-price"><span class="rich-price-currency">{{ o.currency }}</span> {{ o.price.toLocaleString() }}</span>
          <span v-if="o.description" class="xv-t" style="color:var(--muted);font-size:14px">{{ o.description }}</span>
          <div class="xv-stack" style="flex:1;gap:4px">
            <div v-for="f in o.facts" :key="f.label" class="xv-row" style="justify-content:space-between;align-items:flex-start;flex-wrap:nowrap">
              <span class="xv-t" style="color:var(--muted);font-size:14px">{{ f.label }}</span>
              <span class="xv-t" style="font-size:14px;text-align:right">{{ f.value }}</span>
            </div>
          </div>
          <span v-if="o.preview" class="xv-t" style="font-size:14px">{{ o.preview }}</span>
          <button
            type="button"
            class="act act-filled"
            :class="selected.includes(o.value) ? 'act-light' : 'act-filled'"
            :disabled="disabled || undefined"
            :aria-pressed="selected.includes(o.value)"
            :aria-label="t('chat.select_name', { name: o.label })"
            data-action="surface.edit"
            :data-target="node.key"
            @click="select(o.value)"
          >{{ selected.includes(o.value) ? t("chat.selected") : t("chat.select") }}</button>
        </div>
      </div>
    </div>
  </Workspace>
</template>
