<script lang="ts">
import { computed, defineAsyncComponent, defineComponent, h, nextTick, onMounted, onUnmounted, ref, Suspense, watch, type Ref, type VNodeChild } from "vue";
import { t } from "../i18n";
import type { AgentPort, ApprovalVerdict, Checkpoint, RewindPlan, RewindResult, RewindScope } from "../port/port";
import type { ExtensionSurface } from "../port/wire";
import type { PlanAction } from "../port/session";
import type { Item, Waiting } from "../state/session";
import { compactionFold } from "./compactionfold";
import { toolFailed } from "./cards/outcome";
import ApprovalCard from "./cards/ApprovalCard.vue";
import AskCard from "./cards/AskCard.vue";
import CompactionCard from "./cards/CompactionCard.vue";
import ElicitCard from "./cards/ElicitCard.vue";
import ExtensionCard from "./cards/ExtensionCard.vue";
import GuardianCard from "./cards/GuardianCard.vue";
import NoticeCard from "./cards/NoticeCard.vue";
import ReadsCard from "./cards/ReadsCard.vue";
import RememberCard from "./cards/RememberCard.vue";
import SayCard, { type ReplyActions } from "./cards/SayCard.vue";
import ToolCardSafe from "./cards/ToolCardSafe.vue";
import DeliveryCard from "./document/DeliveryCard.vue";
import ScrollJump from "./ScrollJump.vue";
import { deliveriesByReply } from "./document/deliveries";
import { landing as landingOf } from "./jumpreach";
import Boundary from "./Boundary.vue";
import Await from "./Await.vue";
// The chart renderer loads with the first settled chart call, not with the
// transcript shell.
const ChartCard = defineAsyncComponent(() => import("./chart/ChartCard.vue"));
import { chartOfTool } from "./chart/spec";
import UserCard from "./cards/UserCard.vue";
import WorkedLine from "./cards/WorkedLine.vue";
import SubagentGroup, { workLanes } from "./cards/SubagentGroup.vue";
import { revealNested } from "./cards/nestreveal";
import BroughtResults from "./BroughtResults.vue";
import StudioIcon from "./StudioIcon.vue";
import Rail from "./Rail.vue";
import { railMarks, type RailMark } from "./railmarks";
import type { HistoryPaging } from "./useHistoryPages";
import { DEFAULT_ROW_PX, windowFor } from "./virtual_window";

interface Props {
  historyPaging?: HistoryPaging;
  items: Item[];
  port?: Pick<AgentPort, "workspaceImageURL"> & Partial<Pick<AgentPort, "surfaceAction" | "surfaceActionState" | "cancelQueued" | "engageQuestion" | "stopToolCall" | "refinePrompt" | "toolOutput">>;
  revision: number;
  waiting: Waiting;
  scroll: Ref<HTMLDivElement | null>;
  hidden: boolean;
  focus: { call: string; n: number } | { item: string; n: number } | null;
  find?: { id: string; nth: number; n: number; mode?: { regex?: boolean; caseSensitive?: boolean } } | null;
  query?: string;
  onApprove: (itemId: string, id: string, v: ApprovalVerdict) => Promise<void>;
  onFullAccess: (itemId: string) => Promise<void>;
  onPlan: (itemId: string, id: string, action: PlanAction) => Promise<void>;
  onAnswer: (itemId: string, id: string, answers: { questionId: string; selected: string[]; value?: Record<string, unknown> }[]) => Promise<void>;
  // Absent where nothing may be taken back — a read-only run tab has no memory
  // of its own to forget — and the settled promise is what the card's own busy
  // state waits on.
  onForget?: (itemId: string, name: string) => void | Promise<void>;
  onSettings?: (at?: string) => void;
  onExtInvoke: (name: string) => void;
  takeovers?: Record<string, ExtensionSurface>;
  reply?: ReplyActions;
  onResend?: (turn: number, text: string) => Promise<void>;
  onWithdraw?: (itemId: string) => void | Promise<void>;
  onExtSubmit: (pluginId: string, surfaceId: string, values: Record<string, unknown>) => void | Promise<void>;
  needsProject: boolean;
  onOpenProject: () => void;
  onKeepHere: () => void;
  onSuggest?: (text: string) => void;
  foldWork?: boolean;
  turnRunning?: boolean;
  scope?: string;
  checkpoints: Map<string, Checkpoint>;
  onPrepareRewind: (turn: number, scope: RewindScope) => Promise<RewindPlan>;
  onPrepareFileRevert: (path: string) => Promise<RewindPlan>;
  onCommitFileRevert: (planId: string, resolution?: string) => Promise<RewindResult>;
  onCommitRewind: (planId: string, text?: string) => Promise<RewindResult>;
  entering: string[];
  onEntered: (ids: string[]) => void;
  brought?: { ids: string[]; bring: (id: string) => void; dismiss: (id: string) => void };
}

type Activity = { kind: "activity"; key: string; items: Item[] };
type Plain = { kind: "plain"; key: string; item: Item };
type Agents = { kind: "agents"; key: string; tasks: Extract<Item, { t: "tool" }>[] };
type Group = Activity | Plain | Agents;

const isWork = (item: Item) => (item.t === "tool" && !chartOfTool(item.tool)) || item.t === "reads" || item.t === "worked" || item.t === "guardian";

function grouped(items: Item[]): Group[] {
  const out: Group[] = [];
  for (let i = 0; i < items.length; i++) {
    const item = items[i];
    if (!isWork(item)) {
      out.push({ kind: "plain", key: item.id, item });
      continue;
    }
    const batch: Item[] = [item];
    while (i + 1 < items.length && isWork(items[i + 1])) batch.push(items[++i]);
    // Two or more delegates sent out side by side read as a group of their own,
    // outside the work fold; a lone one stays in the execution group.
    for (const lane of workLanes(batch)) {
      if (lane.agents) out.push({ kind: "agents", key: `agents:${lane.agents[0].id}`, tasks: lane.agents });
      else out.push({ kind: "activity", key: `activity:${lane.items[0].id}`, items: lane.items });
    }
  }
  return out;
}

const failureOf = (item: Item) => item.t === "tool" ? toolFailed(item.tool) : item.t === "reads" ? item.tools.some(toolFailed) : false;

export default defineComponent((props: Props) => {
  const flow = ref<HTMLDivElement | null>(null);
  const unfolded = ref(false);
  const showEarlier = ref<Record<string, boolean>>({});
  const pinned = ref(true);
  const owed = computed(() => new Set(props.entering));

  const fold = computed(() => compactionFold(props.items));
  const marks = computed<RailMark[]>(() =>
    railMarks(props.items, (id) => props.checkpoints.get(id)?.files ?? 0),
  );
  const morePages = computed(() => props.historyPaging?.hasMore.value ?? false);
  const pageBusy = computed(() => props.historyPaging?.busy.value ?? false);
  const pageFailed = computed(() => props.historyPaging?.failed.value ?? false);
  const shown = computed(() => (unfolded.value ? props.items : props.items.slice(fold.value.cut)));
  const groups = computed(() => grouped(shown.value));
  const deliveries = computed(() => deliveriesByReply(props.items));

  // Only the groups around the viewport are mounted; spacers above and below
  // keep the real scroll height. The list itself stays whole in state. While
  // pinned to the tail (the default, and every streamed arrival), the window
  // anchors to the end of the list instead of a scrollTop that no layout has
  // produced yet.
  const viewportPx = ref(0);
  const scrollTop = ref(0);
  const win = computed(() => {
    const count = groups.value.length;
    if (pinned.value) {
      const tailTop = Math.max(0, count * DEFAULT_ROW_PX - viewportPx.value);
      return windowFor(count, tailTop, viewportPx.value);
    }
    return windowFor(count, scrollTop.value, viewportPx.value);
  });
  const measureViewport = () => {
    const root = props.scroll.value;
    viewportPx.value = root?.clientHeight || 0;
  };
  const onWindowScroll = () => {
    const root = props.scroll.value;
    if (root) scrollTop.value = root.scrollTop;
    onScroll();
  };

  const landed = ref(0);
  // How many times a jump re-derives where its host group sits: once on the row
  // estimate, once more from what that pass mounted.
  const LAND_PASSES = 2;
  const esc = (value: string) => value.replace(/[\\"]/g, (ch) => `\\${ch}`);
  const selectorOf = (focus: NonNullable<Props["focus"]>) =>
    "item" in focus ? `[data-item="${esc(focus.item)}"]` : `[data-call="${esc(focus.call)}"]`;
  const holds = (item: Item, focus: NonNullable<Props["focus"]>) =>
    "item" in focus
      ? item.id === focus.item
      : item.t === "tool" && (item.tool.id === focus.call || item.children.some((child) => child.id === focus.call));

  // A hidden pane has no geometry, so the request is held rather than spent
  // until this transcript is on screen; mount order then cannot matter either.
  const landOn = async (focus: NonNullable<Props["focus"]>): Promise<boolean> => {
    if ("call" in focus) revealNested(focus.call);
    const root = props.scroll.value;
    if (!root) return false;
    const selector = selectorOf(focus);
    let target = root.querySelector<HTMLElement>(selector);
    if (!target) {
      if (!unfolded.value && props.items.some((item) => holds(item, focus))) unfolded.value = true;
      const hostIndex = groups.value.findIndex((group) =>
        group.kind === "agents" ? group.tasks.some((task) => holds(task, focus))
          : group.kind === "activity" ? group.items.some((item) => holds(item, focus))
            : holds(group.item, focus));
      const host = hostIndex >= 0 ? groups.value[hostIndex] : undefined;
      if (host?.kind === "activity") showEarlier.value = { ...showEarlier.value, [host.key]: true };
      await nextTick();
      target = root.querySelector<HTMLElement>(selector);
      // The target may sit outside the mounted window: scroll its host group
      // into range first, then look again once that slice has mounted. The row
      // height is an estimate, so a second, bounded pass corrects it from the
      // offset the host chunk actually landed at; a jump that still finds nothing
      // gives the position back instead of leaving the view parked on the guess,
      // and the request stays unspent so the next revision may answer it.
      if (!target && hostIndex >= 0) {
        const was = root.scrollTop;
        const wasPinned = pinned.value;
        for (let pass = 0; pass < LAND_PASSES && !target; pass++) {
          pinned.value = false;
          const mounted = hostIndex >= win.value.start
            ? root.querySelectorAll<HTMLElement>(".chunk")[hostIndex - win.value.start]
            : undefined;
          // offsetTop is measured against the offset parent, not this scroller's
          // content, so the correction moves by the difference it really sits at.
          const at = mounted
            ? root.scrollTop + mounted.getBoundingClientRect().top - root.getBoundingClientRect().top
            : hostIndex * DEFAULT_ROW_PX;
          root.scrollTop = at;
          scrollTop.value = root.scrollTop;
          await nextTick();
          target = root.querySelector<HTMLElement>(selector);
        }
        if (!target) {
          root.scrollTop = was;
          scrollTop.value = root.scrollTop;
          pinned.value = wasPinned;
        }
      }
    }
    if (!target) return false;
    let opened = false;
    for (let det = target.closest("details"); det; det = det.parentElement?.closest("details") ?? null) {
      if (!det.open) {
        det.open = true;
        opened = true;
      }
    }
    if (opened) await nextTick();
    target.scrollIntoView({ block: "center" });
    return true;
  };

  const tryLand = () => {
    const focus = props.focus;
    if (props.hidden || !focus || landed.value === focus.n) return;
    void landOn(focus).then((done) => { if (done) landed.value = focus.n; });
  };
  onMounted(tryLand);
  watch([() => props.hidden, () => props.focus, () => props.revision], tryLand);

  const nearBottom = () => {
    const root = props.scroll.value;
    if (!root) return true;
    return root.scrollHeight - root.scrollTop - root.clientHeight <= 48;
  };
  const follow = () => {
    const root = props.scroll.value;
    if (!root || props.hidden) return;
    void nextTick(() => {
      if (pinned.value) {
        root.scrollTop = root.scrollHeight;
        scrollTop.value = root.scrollTop;
      }
    });
  };
  const onScroll = () => { pinned.value = nearBottom(); };
  const onWheel = (e: WheelEvent) => { if (e.deltaY < 0) pinned.value = false; };

  onMounted(() => {
    const root = props.scroll.value;
    root?.addEventListener("scroll", onWindowScroll, { passive: true });
    root?.addEventListener("wheel", onWheel, { passive: true });
    measureViewport();
    follow();
    if (props.entering.length) queueMicrotask(() => props.onEntered(props.entering));
  });
  onUnmounted(() => {
    const root = props.scroll.value;
    root?.removeEventListener("scroll", onWindowScroll);
    root?.removeEventListener("wheel", onWheel);
  });
  watch(() => props.revision, follow);
  watch(() => props.hidden, (hidden) => { if (!hidden) follow(); });
  watch(() => props.entering.join("\n"), () => { if (props.entering.length) queueMicrotask(() => props.onEntered(props.entering)); });

  // Track previous item counts per group for the bump animation on the
  // activity-head count span. A group whose count moved gets data-moved="" on the
  // span so the stylesheet can play the pop-in transition.
  const prevCounts = new Map<string, number>();

  const blockTops = (): number[] => {
    const root = props.scroll.value;
    if (!root) return [];
    return [...root.querySelectorAll<HTMLElement>("[data-block-anchor]")].map((el) => el.offsetTop).sort((a, b) => a - b);
  };
  const jumpToward = (dir: "up" | "down", step: boolean) => {
    void step;
    const root = props.scroll.value;
    if (!root) return;
    const to = landingOf(dir, blockTops(), root.scrollTop, root.clientHeight, root.scrollHeight);
    pinned.value = false;
    root.scrollTop = to === "end" ? root.scrollHeight : to;
    scrollTop.value = root.scrollTop;
  };

  const earlierButton = (group: Activity) => {
    const full = group.items.length > 6;
    if (!full) return null;
    const open = !!showEarlier.value[group.key];
    return h("button", {
      type: "button",
      class: "activity-earlier",
      "data-action": "activity.earlier",
      "aria-expanded": open,
      onClick: () => { showEarlier.value = { ...showEarlier.value, [group.key]: !open }; },
    }, [
      h("span", t("chat.n_earlier_steps", { n: group.items.length - 6 })),
      h("span", { class: "activity-earlier-kinds" }),
      h(StudioIcon, { name: "down" }),
    ]);
  };

  const activity = (group: Activity) => {
    const open = !!showEarlier.value[group.key];
    const rows = open || group.items.length <= 6 ? group.items : group.items.slice(-6);
    const failures = group.items.filter(failureOf).length;
    const running = group.items.some((item) => item.t === "tool" && item.running);
    const count = group.items.length;
    const moved = prevCounts.get(group.key) !== undefined && prevCounts.get(group.key) !== count;
    prevCounts.set(group.key, count);
    return h("details", {
      class: "activity-group",
      key: group.key,
      "data-failed": failures > 0 ? "" : undefined,
      "data-running": running ? "" : undefined,
      open: running || failures > 0 || undefined,
    }, [
      h("summary", { class: "activity-head" }, [
        h(StudioIcon, { name: failures > 0 ? "warning" : running ? "loading" : "check", class: "activity-status-icon" }),
        h("span", { class: "activity-title" }, t("chat.work_in_between")),
        h("span", { class: "activity-count bump" }, [
          h("span", { key: count, "data-moved": moved ? "" : undefined }, t("chat.count_actions", { count })),
        ]),
      ]),
      h("div", { class: "activity-body" }, [earlierButton(group), ...rows.map((item) => card(item, true))]),
    ]);
  };

  const card = (item: Item, inActivity = false): VNodeChild => {
    switch (item.t) {
      case "user":
        return h(UserCard, {
          item,
          port: props.port as AgentPort | undefined,
          cp: props.checkpoints.get(item.id),
          onResend: props.onResend,
          onWithdraw: props.onWithdraw,
          onPrepareRewind: props.onPrepareRewind,
          onCommitRewind: props.onCommitRewind,
        });
      case "say": {
        if (!item.text && !item.reasoning) return null;
        const files = deliveries.value.get(item.id);
        const sayNode = h(SayCard, { item, settled: item.done, reply: props.reply, quiet: inActivity });
        if (!files || files.length === 0) return sayNode;
        return [sayNode, h(DeliveryCard, { files, reply: props.reply })];
      }
      case "tool": {
        if (item.tool.name === "ask") return null;
        const toolCard = h(ToolCardSafe, {
          tool: item.tool,
          running: item.running,
          activity: inActivity,
          children: item.children,
          readOutput: props.port?.toolOutput?.bind(props.port),
          omitted: item.omitted,
          takeover: item.tool.id ? props.takeovers?.[`tool:${item.tool.id}`] : undefined,
          onExtInvoke: props.onExtInvoke,
          onPrepareFileRevert: props.onPrepareFileRevert,
          onCommitFileRevert: props.onCommitFileRevert,
          onStop: props.port?.stopToolCall && item.tool.id ? () => void props.port!.stopToolCall!(item.tool.id!).catch(() => {}) : undefined,
        });
        const chart = inActivity ? null : chartOfTool(item.tool);
        return chart
          ? h(Boundary, { retryKey: item.tool.args, fallback: toolCard }, () => h(Suspense, { fallback: () => toolCard }, () => h(ChartCard, { spec: chart, callId: item.tool.id })))
          : toolCard;
      }
      case "reads":
        return h(ReadsCard, { tools: item.tools });
      case "guardian":
        return h(GuardianCard, { g: item.g });
      case "approval":
        return h(ApprovalCard, { item, onApprove: props.onApprove, onFullAccess: props.onFullAccess, onPlan: props.onPlan });
      case "ask":
        return item.ask.origin
          ? h(ElicitCard, { item, onAnswer: props.onAnswer })
          : h(AskCard, { item, onAnswer: props.onAnswer, onEngage: props.port?.engageQuestion?.bind(props.port), refine: props.port?.refinePrompt?.bind(props.port) });
      case "compaction":
        return h(CompactionCard, { c: item.c, done: item.done });
      case "remember":
        return h(RememberCard, {
          m: item.m,
          forgotten: item.forgotten,
          onForget: props.onForget ? (name: string) => props.onForget!(item.id, name) : undefined,
        });
      case "worked":
        return h(WorkedLine, { ms: item.ms, startedAt: item.startedAt });
      case "extension":
        return h(ExtensionCard, { ext: item.ext, onInvoke: props.onExtInvoke, onSubmit: props.onExtSubmit });
      case "notice":
        return h(NoticeCard, { item, onSettings: props.onSettings });
      default:
        return null;
    }
  };

  const entry = (item: Item): VNodeChild => h("div", {
    class: "chunk",
    key: item.id,
  }, [
    h("div", {
      class: "enterbox",
      "data-item": item.id,
      "data-enter": owed.value.has(item.id) ? "" : undefined,
      "data-call": item.t === "tool" && item.tool.id ? item.tool.id : undefined,
    }, [card(item)]),
  ]);

  return () => {
    const paging = props.historyPaging;
    const empty = props.items.length === 0 && !morePages.value && !pageBusy.value && !pageFailed.value;
    return h("div", {
      class: "scroll",
      "data-pane": "flow",
      ref: props.scroll,
      hidden: props.hidden,
    }, [
      h("div", { class: "flow-edge", "aria-hidden": "true" }),
      h("div", {
        class: "flow",
        ref: flow,
        "data-empty": empty ? "" : undefined,
      }, [        morePages.value ? h("button", {
          type: "button",
          class: "history-more",
          "data-action": "history.load-earlier",
          disabled: pageBusy.value,
          onClick: () => void paging?.more().catch(() => {}),
        }, pageBusy.value ? t("common.loading") : t("chat.load_earlier_messages")) : pageFailed.value ? h("button", {
          type: "button",
          class: "history-more",
          "data-action": "history.reload",
          onClick: () => void paging?.reload().catch(() => {}),
        }, t("chat.history_could_not_be_loaded")) : null,
        fold.value.cut > 0 ? h("button", {
          type: "button",
          class: "fold-earlier",
          "data-action": "transcript.unfold-compacted",
          "aria-expanded": unfolded.value,
          onClick: () => { unfolded.value = !unfolded.value; },
        }, [
          h("i", { "aria-hidden": "true" }),
          h("span", t("chat.n_earlier_messages_folded", { n: fold.value.folded })),
          h("b", t(unfolded.value ? "chat.hide_the_folded_content" : "chat.show_the_folded_content")),
        ]) : null,
        empty ? h("div", { class: "hero empty" }, [
          h(StudioIcon, { name: "chat" }),
          h("p", { class: "t" }, t(props.needsProject ? "chat.open_a_project_first" : "chat.describe_the_task_reasonix_takes")),
          h("p", { class: "s" }, t(props.needsProject ? "chat.reading_code_running_tests_and" : "chat.it_can_read_code_research")),
          props.needsProject ? h("div", { class: "herogo" }, [
            h("button", { class: "pick", type: "button", "data-action": "workspace.add", onClick: props.onOpenProject }, t("chat.open_a_project")),
            h("button", { class: "stay", type: "button", onClick: props.onKeepHere }, t("chat.stay_where_i_am")),
          ]) : null,
        ]) : null,
        h("div", { class: "vt-spacer", "aria-hidden": "true", style: { height: `${win.value.topPad}px` } }),
        ...groups.value.slice(win.value.start, win.value.end).map((group) => group.kind === "agents"
          ? h("div", { class: "chunk agents-chunk", key: group.key }, [h(SubagentGroup, { tasks: group.tasks, port: props.port })])
          : group.kind === "activity"
            ? h("div", { class: "chunk activity-chunk", key: group.key }, [activity(group)])
            : entry(group.item)),
        h("div", { class: "vt-spacer", "aria-hidden": "true", style: { height: `${win.value.bottomPad}px` } }),
        props.brought && props.brought.ids.length > 0 ? h(BroughtResults, {
          items: props.items,
          ids: props.brought.ids,
          onDismiss: props.brought.dismiss,
          takeovers: props.takeovers ?? {},
          onExtInvoke: props.onExtInvoke,
          onPrepareFileRevert: props.onPrepareFileRevert,
          onCommitFileRevert: props.onCommitFileRevert,
          port: props.port as Pick<AgentPort, "stopToolCall"> | undefined,
        }) : null,
        props.waiting.ttftSince ? h(Await, { since: props.waiting.ttftSince, retry: props.waiting.retry }) : null,
        h("div", { class: "flow-end", "aria-hidden": "true" }),
      ]),
      h(ScrollJump, {
        scroll: props.scroll,
        flow,
        active: !props.hidden,
        onJump: jumpToward,
      }),
      h(Rail, {
        marks: marks.value,
        total: props.items.length,
        scroll: props.scroll,
        flow,
        scope: props.scope ?? "",
        bound: !props.hidden,
        earlier: props.historyPaging?.earlier.value ?? 0,
        onLoadEarlier: props.historyPaging?.hasMore.value ? () => { void paging?.more().catch(() => {}); } : undefined,
        onJump: (mark: RailMark) => {
          const root = props.scroll.value;
          const inner = flow.value;
          if (!root || !inner) return;
          const own = inner.querySelector<HTMLElement>(`[data-item="${CSS.escape(mark.id)}"]`);
          own?.scrollIntoView({ block: "center" });
        },
      }),
    ]);
  };
}, {
  name: "Transcript",
  props: [
    "historyPaging", "items", "port", "revision", "waiting", "scroll", "hidden", "focus", "find", "query",
    "onApprove", "onFullAccess", "onPlan", "onAnswer", "onForget", "onSettings", "onExtInvoke", "takeovers",
    "reply", "onResend", "onWithdraw", "onExtSubmit", "needsProject", "onOpenProject", "onKeepHere",
    "onSuggest", "foldWork", "turnRunning", "scope", "checkpoints", "onPrepareRewind", "onPrepareFileRevert",
    "onCommitFileRevert", "onCommitRewind", "entering", "onEntered", "brought",
  ],
});
</script>
