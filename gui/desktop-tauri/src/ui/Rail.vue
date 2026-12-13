<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch, type Ref } from "vue";
import { t } from "../i18n";
import StudioIcon from "./StudioIcon.vue";
import { fold, grow, HEAD, nearest, place, viewBand, within } from "./railgeom";
import type { RailMark } from "./railmarks";

const props = defineProps<{
  marks: RailMark[];
  total: number;
  scroll: Ref<HTMLDivElement | null>;
  flow: Ref<HTMLDivElement | null>;
  onJump: (mark: RailMark) => void;
  scope: string;
  bound: boolean;
  earlier?: number;
  onLoadEarlier?: () => void;
}>();

const BOOKMARK_KEY = "rx-rail-marks";

function bookmarkKey(scope: string) {
  return `${BOOKMARK_KEY}:${scope}`;
}

function loadBookmarks(scope: string): Set<string> {
  if (!scope) return new Set();
  try {
    const raw = localStorage.getItem(bookmarkKey(scope));
    const list = raw ? (JSON.parse(raw) as unknown) : [];
    return new Set(Array.isArray(list) ? list.filter((x): x is string => typeof x === "string") : []);
  } catch {
    return new Set();
  }
}

function saveBookmarks(scope: string, marks: Set<string>) {
  if (!scope) return;
  try {
    localStorage.setItem(bookmarkKey(scope), JSON.stringify([...marks]));
  } catch {}
}

const host = ref<HTMLDivElement | null>(null);
const tops = ref<number[]>([]);
const band = ref<{ top: number; height: number } | null>(null);
const at = ref(-1);
const keyed = ref(false);
const opened = ref<number | null>(null);
const stars = ref<Set<string>>(loadBookmarks(props.scope));
const here = ref(-1);

let closerTimer: ReturnType<typeof setTimeout> | undefined;
const hold = () => { if (closerTimer !== undefined) { clearTimeout(closerTimer); closerTimer = undefined; } };
const release = () => {
  hold();
  closerTimer = setTimeout(() => { opened.value = null; }, 200);
};

const geom = ref({ rail: 1 });

watch(() => props.scope, (next, prev) => {
  if (prev === next) return;
  if (prev || !next || stars.value.size === 0) {
    stars.value = loadBookmarks(next);
  } else {
    const loaded = loadBookmarks(next);
    const merged = new Set([...loaded, ...stars.value]);
    saveBookmarks(next, merged);
    stars.value = merged;
  }
});

function star(msgIndex: number | undefined) {
  if (msgIndex === undefined) return;
  const key = String(msgIndex);
  const next = new Set(stars.value);
  if (next.has(key)) next.delete(key);
  else next.add(key);
  saveBookmarks(props.scope, next);
  stars.value = next;
}

function starred(m: RailMark | undefined) {
  return m?.msgIndex !== undefined && stars.value.has(String(m.msgIndex));
}

const head = computed(() => (props.earlier ?? 0) > 0 && props.onLoadEarlier ? HEAD : 0);

function computeFractions() {
  const root = props.scroll.value;
  const inner = props.flow.value;
  if (!root || !inner) return props.marks.map((m) => m.at / Math.max(1, props.total - 1));
  const height = root.scrollHeight;
  const base = root.getBoundingClientRect().top - root.scrollTop;
  if (height <= 0) return props.marks.map((m) => m.at / Math.max(1, props.total - 1));
  return props.marks.map((m) => {
    const own = inner.querySelector<HTMLElement>(`[data-item="${CSS.escape(m.id)}"]`);
    if (own) {
      const box = own.getBoundingClientRect();
      if (box.height > 0) return (box.top - base) / height;
    }
    return m.at / Math.max(1, props.total - 1);
  });
}

function measure() {
  const root = props.scroll.value;
  const box = host.value;
  const rail = root?.clientHeight ?? 0;
  if (!root || !box || rail <= 0) return;
  box.style.setProperty("--rail-h", rail + "px");
  geom.value = { rail };
  tops.value = place(computeFractions(), rail, head.value);
  follow();
}

function follow() {
  const root = props.scroll.value;
  if (root) band.value = viewBand(root.scrollTop, root.clientHeight, root.scrollHeight, geom.value.rail, head.value);
}

// Until the rail has a measured height there is no position to place a mark at,
// and one stacked button per message costs DOM for the whole history. A grown
// list keeps its dots through the frame before re-measure instead of blinking.
const view = computed(() =>
  tops.value.length > props.marks.length ? [] : fold(tops.value),
);

let raf = 0;
let moved = 0;
let roObs: ResizeObserver | null = null;

function schedMeasure() {
  if (raf) return;
  raf = requestAnimationFrame(() => { raf = 0; measure(); });
}

watch([() => props.marks, () => props.total, () => props.scroll.value, () => props.flow.value, head], () => {
  raf = requestAnimationFrame(measure);
}, { flush: "post" });

onMounted(() => {
  raf = requestAnimationFrame(measure);
  const root = props.scroll.value;
  const inner = props.flow.value;
  if (root && inner) {
    roObs = new ResizeObserver(schedMeasure);
    roObs.observe(inner);
    roObs.observe(root);
    const onScroll = () => {
      if (!moved) moved = requestAnimationFrame(() => { moved = 0; follow(); });
    };
    root.addEventListener("scroll", onScroll, { passive: true });
  }
});

onUnmounted(() => {
  if (raf) cancelAnimationFrame(raf);
  if (moved) cancelAnimationFrame(moved);
  roObs?.disconnect();
  clearTimeout(closerTimer);
});

function onKey(e: KeyboardEvent) {
  if (!props.bound) return;
  if (!(e.metaKey || e.ctrlKey) || (e.key !== "ArrowUp" && e.key !== "ArrowDown")) return;
  const el = e.target as HTMLElement | null;
  if (el && (el.tagName === "TEXTAREA" || el.tagName === "INPUT" || el.isContentEditable)) return;
  const root = props.scroll.value;
  if (!root || tops.value.length === 0) return;
  const up = e.key === "ArrowUp";
  let pick: number;
  if (here.value >= 0) {
    pick = here.value + (up ? -1 : 1);
  } else {
    const [seen] = place([root.scrollTop / Math.max(1, root.scrollHeight)], geom.value.rail, head.value);
    const near = tops.value.reduce((best, top, i) => (Math.abs(top - seen) < Math.abs(tops.value[best] - seen) ? i : best), 0);
    pick = up ? near : Math.min(near + 1, tops.value.length - 1);
  }
  if (pick < 0 || pick >= props.marks.length) return;
  here.value = pick;
  e.preventDefault();
  props.onJump(props.marks[pick]);
  const slot = view.value.findIndex((v) => pick >= v.from && pick <= v.to);
  if (slot < 0) return;
  at.value = slot;
  keyed.value = true;
  setTimeout(() => { if (at.value === slot) at.value = -1; keyed.value = false; }, 1400);
}

onMounted(() => addEventListener("keydown", onKey));
onUnmounted(() => removeEventListener("keydown", onKey));

function aim(y: number) {
  const next = nearest(view.value, y);
  at.value = next;
  keyed.value = false;
  const hit = next >= 0 ? view.value[next] : null;
  if (!hit) return;
  hold();
  opened.value = hit.single ? null : next;
}

function clamp(y: number, edge: number) {
  return Math.min(Math.max(y, edge), Math.max(edge, geom.value.rail - edge));
}

const shown = computed(() =>
  opened.value === null && at.value >= 0 && at.value < view.value.length && view.value[at.value].single
    ? view.value[at.value]
    : null,
);
const peek = computed(() => shown.value ? props.marks[shown.value.from] : null);
const run = computed(() => opened.value !== null ? view.value[opened.value] : undefined);
</script>

<template>
  <div v-if="marks.length >= 3" ref="host" class="railhost">
    <button
      v-if="head > 0"
      type="button"
      class="srail-earlier"
      data-action="history.more"
      :aria-label="t('chat.n_more_messages_before_these', { n: earlier ?? 0 })"
      @click="onLoadEarlier?.()"
    >
      <StudioIcon name="arrow" />
      {{ earlier ?? 0 }}
      <span class="srail-tip" aria-hidden="true">{{ t("chat.n_more_messages_before_these", { n: earlier ?? 0 }) }}</span>
    </button>
    <nav
      class="srail"
      :aria-label="t('chat.what_you_said')"
      data-action-click="rail.jump"
      @mousemove="(e) => { const rect = (e.currentTarget as HTMLElement).getBoundingClientRect(); aim((e.clientY - rect.top) * (geom.rail / rect.height || 1)); }"
      @mouseleave="() => { at = -1; release(); }"
      @click="(e) => {
        if (e.target !== e.currentTarget || at < 0 || at >= view.length) return;
        const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
        const y = (e.clientY - rect.top) * (geom.rail / rect.height || 1);
        onJump(marks[within(tops, view[at], y)]);
      }"
    >
      <div v-if="band" class="srail-band" :style="{ top: band.top + 'px', height: band.height + 'px' }" />
      <button
        v-for="(v, i) in view"
        :key="v.single ? marks[v.from].id : `fold-${v.from}`"
        type="button"
        class="srail-m"
        :style="{
          top: ((v.top + v.bottom) / 2) + 'px',
          ...(v.single ? {} : { height: Math.max(4, v.bottom - v.top) + 8 + 'px', marginTop: -((Math.max(4, v.bottom - v.top) + 8) / 2) + 'px' }),
        }"
        :data-on="i === at ? '' : undefined"
        :data-keyed="i === at && keyed ? '' : undefined"
        :data-folded="!v.single ? '' : undefined"
        :data-starred="(() => { let lit = starred(marks[v.from]); for (let k = v.from + 1; !lit && k <= v.to; k++) lit = starred(marks[k]); return lit; })() ? '' : undefined"
        :data-seen="band !== null && v.bottom >= band.top && v.top <= band.top + band.height ? '' : undefined"
        :data-edits="v.single && marks[v.from].files > 0 ? '' : undefined"
        :aria-label="v.single
          ? t('chat.jump_to_what_you_said', { text: marks[v.from].text.slice(0, 40) })
          : t('chat.jump_to_questions_a_to', { a: v.from + 1, b: v.to + 1 })"
        data-action-click="rail.jump"
        data-action-contextmenu="rail.star"
        data-action-keydown="rail.star"
        @focus="(e) => { if ((e.currentTarget as HTMLElement).matches(':focus-visible')) at = i; }"
        @blur="at = -1"
        @click="() => {
          if (v.single) { onJump(marks[v.from]); return; }
          if (opened === i) { opened = null; onJump(marks[v.from]); return; }
          opened = i;
        }"
        @contextmenu.prevent="star(marks[v.from].msgIndex)"
        @keydown="(e) => { if (e.key !== 's' && e.key !== 'S') return; e.preventDefault(); star(marks[v.from].msgIndex); }"
      >
        <i :style="{
          '--w': (v.single ? (marks[v.from].files > 0 ? 14 : 10) : 12) + (at >= 0 && v.single ? grow(Math.abs(i - at)) : 0) + 'px',
          ...(!v.single ? { '--h': Math.max(4, v.bottom - v.top) + 'px' } : {}),
        }" />
      </button>
    </nav>
    <div
      v-if="run && !run.single"
      class="srail-sub"
      :style="{ top: clamp((run.top + run.bottom) / 2, 150) + 'px' }"
      @mouseenter="hold"
      @mouseleave="release"
    >
      <div class="srail-subhd">{{ t("chat.questions_a_to_b", { a: run.from + 1, b: run.to + 1 }) }}</div>
      <button
        v-for="(mk, k) in marks.slice(run.from, run.to + 1)"
        :key="mk.id"
        type="button"
        class="srail-subrow"
        data-action="rail.pick"
        @click="() => { opened = null; onJump(mk); }"
      >
        <span class="n">{{ run.from + k + 1 }}</span>
        <span class="tx">{{ mk.text.slice(0, 60) }}</span>
        <StudioIcon v-if="starred(mk)" name="sparkle" class="srail-star" />
      </button>
    </div>
    <div
      v-if="shown && peek"
      class="srail-peek"
      :style="{ top: clamp(shown.top, 44) + 'px' }"
      role="tooltip"
    >
      <div class="hd">
        <span>{{ t("chat.your_message_n", { n: shown.from + 1 }) }}</span>
        <template v-if="peek.files > 0">
          <span class="dot">·</span>
          <span>{{ t("chat.changed_n_files", { n: peek.files }) }}</span>
        </template>
      </div>
      <div class="tx">{{ peek.text }}</div>
      <div class="keys">{{ t("chat.click_to_jump_right_click") }}</div>
    </div>
  </div>
</template>
