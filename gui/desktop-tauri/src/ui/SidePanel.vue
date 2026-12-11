<script setup lang="ts">
import { onMounted, onUnmounted, ref, useId } from "vue";
import { t } from "../i18n";
import { reason } from "../i18n/kernel";
import type { AgentPort } from "../port/port";
import type { SideProgress } from "../port/side";
import Markdown from "./Markdown.vue";
import StudioIcon from "./StudioIcon.vue";

interface Turn {
  role: "me" | "side";
  text: string;
  quotes?: string[];
}

interface PendingTurn {
  question: string;
  quotes: string[];
  text: string;
  phase: SideProgress["kind"] | "failed";
  tool?: string;
  since: number;
}

const QUOTE_CAP = 20000;

const props = defineProps<{
  port: AgentPort;
  onClose: () => void;
  onQuote?: (text: string) => void;
}>();

const turns = ref<Turn[]>([]);
const quotes = ref<string[]>([]);
const draft = ref("");
const collapsed = ref(false);
const contentId = useId();
const pending = ref<PendingTurn | null>(null);
const error = ref("");
const panel = ref<HTMLElement | null>(null);
const live = ref(true);
const opened = ref<Promise<string> | null>(null);
const sessionId = ref("");

const busy = () => pending.value !== null && pending.value.phase !== "failed";

onMounted(() => {
  live.value = true;
  const el = panel.value;
  const paneEl = el?.closest(".pane");
  if (!el || !paneEl) return;
  const fit = () => {
    const host = el.offsetParent as HTMLElement | null;
    if (!host) return;
    const bounds = host.getBoundingClientRect();
    const scale = bounds.width / host.offsetWidth || 1;
    const room = (bounds.top - paneEl.getBoundingClientRect().top) / scale - 18;
    el.style.setProperty("--side-room", `${Math.max(0, Math.min(520, Math.floor(room)))}px`);
  };
  fit();
  const obs = new ResizeObserver(fit);
  if (el.offsetParent) obs.observe(el.offsetParent as Element);
  obs.observe(paneEl);
  onUnmounted(() => obs.disconnect());
});

onUnmounted(() => {
  live.value = false;
  const p = opened.value;
  opened.value = null;
  if (p) void p.then((held) => props.port.closeSide(held)).catch(() => {});
});

const lastSelected = ref("");

function rememberSelection() {
  const sel = window.getSelection();
  const text = sel?.toString().trim() ?? "";
  if (text && !(sel?.anchorNode && panel.value?.contains(sel.anchorNode)))
    lastSelected.value = text;
}

onMounted(() => document.addEventListener("selectionchange", rememberSelection));
onUnmounted(() => document.removeEventListener("selectionchange", rememberSelection));

function quoteSelection() {
  const sel = window.getSelection();
  const liveText = sel?.toString().trim() ?? "";
  const text =
    liveText && !(sel?.anchorNode && panel.value?.contains(sel.anchorNode))
      ? liveText
      : lastSelected.value;
  if (!text) {
    error.value = t("composer.select_some_text_in_the");
    return;
  }
  lastSelected.value = "";
  error.value = "";
  if (!quotes.value.includes(text)) quotes.value = [...quotes.value, text.slice(0, QUOTE_CAP)];
}

async function send() {
  const question = draft.value.trim();
  if (!question || busy()) return;
  const sent = quotes.value;
  pending.value = { question, quotes: sent, text: "", phase: "waiting", since: Date.now() };
  error.value = "";
  draft.value = "";
  quotes.value = [];
  try {
    if (!opened.value) {
      opened.value = props.port.openSide().then((held) => { sessionId.value = held; return held; });
    }
    const held = await opened.value;
    if (!live.value) return;
    const answer = await props.port.askSide(held, question, sent, (progress) => {
      if (!live.value) return;
      const cur = pending.value;
      if (cur) {
        pending.value = {
          ...cur,
          text: progress.kind === "text" ? cur.text + (progress.text ?? "") : cur.text,
          phase: progress.kind,
          tool: progress.tool,
        };
      }
    });
    if (!live.value) return;
    turns.value = [...turns.value, { role: "me", text: question, quotes: sent }, { role: "side", text: answer }];
    pending.value = null;
  } catch (e) {
    if (!live.value) return;
    if (!draft.value) draft.value = question;
    if (!quotes.value.length) quotes.value = sent;
    if (!sessionId.value) opened.value = null;
    error.value = reason(e);
    const cur = pending.value;
    if (cur) pending.value = { ...cur, phase: "failed" };
  }
}

function close() {
  live.value = false;
  const p = opened.value;
  opened.value = null;
  if (p) void p.then((held) => props.port.closeSide(held)).catch(() => {});
  props.onClose();
}

function phaseText(phase: string) {
  if (phase === "text") return t("composer.answering");
  if (phase === "thinking") return t("composer.thinking");
  if (phase === "tool") return t("common.working");
  return t("composer.waiting_for_the_model");
}

function elapsedSince(since: number) {
  return Math.floor((Date.now() - since) / 1000) + "s";
}
</script>

<template>
  <aside
    ref="panel"
    class="sidepanel"
    :data-collapsed="collapsed || undefined"
    role="complementary"
    :aria-label="t('composer.side_question')"
    data-action-keydown="side.close"
    @keydown="(e) => { if (e.key !== 'Escape' || e.nativeEvent?.isComposing) return; e.stopPropagation(); close(); }"
  >
    <header>
      <StudioIcon name="chat" />
      <b>{{ t("composer.side_question") }}</b>
      <span class="sidebadge">{{ t("composer.side_badge_read_only") }}</span>
      <span class="sidebadge">{{ t("composer.side_badge_not_main") }}</span>
      <span class="sidebadge">{{ t("composer.side_badge_gone") }}</span>
      <div class="sideactions">
        <button
          type="button"
          class="sidecollapse"
          data-action="side.collapse"
          :aria-expanded="!collapsed"
          :aria-controls="contentId"
          :aria-label="t(collapsed ? 'composer.expand_the_side_question' : 'composer.collapse_the_side_question')"
          :title="t(collapsed ? 'composer.expand_the_side_question' : 'composer.collapse_the_side_question')"
          @click="collapsed = !collapsed"
        >
          <StudioIcon name="down" />
        </button>
        <button
          type="button"
          data-action="side.close"
          :aria-label="t('composer.close_the_side_question')"
          :title="t('composer.close_the_side_question')"
          @click="close()"
        >
          <StudioIcon name="close" />
        </button>
      </div>
    </header>
    <div :id="contentId" class="sidecontent" :hidden="collapsed">
      <div class="sidebody" aria-live="polite">
        <p v-if="turns.length === 0 && !pending" class="sidehint sideempty">
          {{ t("composer.ask_about_this_code_or") }}
        </p>
        <div v-for="(turn, i) in turns" :key="i" class="sideturn" :data-role="turn.role">
          <blockquote v-for="q in turn.quotes" :key="q">{{ q }}</blockquote>
          <Markdown v-if="turn.role === 'side'" :text="turn.text" :images="false" />
          <p v-else>{{ turn.text }}</p>
          <button
            v-if="turn.role === 'side' && onQuote"
            type="button"
            class="sidetomain"
            data-action="side.quote-answer"
            @click="onQuote(`${turn.text.split('\n').map((l) => `> ${l}`).join('\n')}\n`)"
          >
            <StudioIcon name="quote" />
            {{ t("composer.side_quote_to_main") }}
          </button>
        </div>
        <template v-if="pending">
          <div class="sideturn" data-role="me">
            <blockquote v-for="q in pending.quotes" :key="q">{{ q }}</blockquote>
            <p>{{ pending.question }}</p>
          </div>
          <div v-if="pending.text" class="sideturn" data-role="side">
            <Markdown :text="pending.text" :images="false" />
            <small v-if="pending.phase === 'failed'" class="sidehint">{{ t("common.interrupted") }}</small>
          </div>
        </template>
        <p v-if="error" class="sideerr" role="alert">{{ error }}</p>
        <ul v-if="quotes.length > 0 && !busy()" class="sidequotes">
          <li v-for="(q, i) in quotes" :key="q">
            <em>{{ t("composer.side_quote_label") }}</em>
            <span>{{ q }}</span>
            <button
              type="button"
              data-action="side.unquote"
              :aria-label="t('composer.remove_quote_n', { n: i + 1 })"
              @click="quotes = quotes.filter((x) => x !== q)"
            >
              <StudioIcon name="close" />
            </button>
          </li>
        </ul>
      </div>
      <p v-if="busy() && pending" class="sidehint sideprogress" role="status">
        {{ phaseText(pending!.phase) }}
        <template v-if="pending?.tool"> · {{ pending.tool }}</template>
        {{ " · " }}{{ elapsedSince(pending!.since) }}
      </p>
      <footer>
        <p v-if="quotes.length === 0" class="sidenote">{{ t("composer.side_select_first") }}</p>
        <button
          type="button"
          class="sidequote"
          data-action="side.quote"
          :disabled="busy()"
          @click="quoteSelection()"
        >
          {{ t("common.quote_selected_text") }}
        </button>
        <textarea
          :aria-label="t('composer.ask_the_side_question')"
          :value="draft"
          rows="1"
          :readonly="busy()"
          data-action-change="side.draft"
          data-action-keydown="side.send"
          :placeholder="t('composer.ask')"
          @change="(e) => draft = (e.target as HTMLTextAreaElement).value"
          @keydown="(e) => {
            if (e.key === 'Enter' && !e.shiftKey && !(e as KeyboardEvent & { nativeEvent?: Event }).nativeEvent?.isComposing) {
              e.preventDefault();
              void send();
            }
          }"
        />
        <button
          type="button"
          class="sidesend"
          data-action="side.send"
          :disabled="busy() || !draft.trim()"
          @click="void send()"
        >
          {{ t("common.send") }}
        </button>
      </footer>
    </div>
  </aside>
</template>
