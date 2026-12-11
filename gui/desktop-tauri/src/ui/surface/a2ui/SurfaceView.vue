<script lang="ts">
import { defineComponent, h, type PropType, type VNodeChild } from "vue";
import type { ExtensionViewNode } from "../../../port/wire";
import type { SurfaceRuntime } from "./runtime";
import SurfaceKit from "../SurfaceKit.vue";
import SurfaceField from "../SurfaceField.vue";
import SurfaceDiffPreview from "../SurfaceDiffPreview.vue";
import Comparison from "../rich/Comparison.vue";

function renderNode(
  node: ExtensionViewNode,
  values: Record<string, unknown>,
  emit: (key: string, val: unknown) => void,
  inputs: boolean,
  disabled: boolean,
  actionDisabled: boolean,
  onAction: ((id: string) => void) | undefined,
  key: string,
): VNodeChild {
  switch (node.kind) {
    case "text":
      return h("span", { key, class: "xv-t", "data-tone": node.tone }, node.value ?? "");
    case "markdown":
      return h("p", { key, class: "xv-md" }, node.value ?? "");
    case "row":
    case "stack":
      return h("div", { key, class: node.kind === "row" ? "xv-row" : "xv-stack" },
        (node.children ?? []).map((child, i) =>
          renderNode(child, values, emit, inputs, disabled, actionDisabled, onAction, `${key}.${i}`)));
    case "kv":
      return h("div", { key, class: "xv-kv" }, [
        h("span", { class: "k" }, node.key ?? ""),
        h("span", { class: "v" }, node.value ?? ""),
      ]);
    case "meter": {
      const pct = Math.round(Math.max(0, Math.min(1, node.progress ?? 0)) * 100);
      return h("div", { key, class: "xv-meter", role: "progressbar", "aria-valuenow": pct }, [
        h("i", { style: { width: `${pct}%` } }),
        node.label ? h("span", { class: "lb" }, node.label) : null,
      ]);
    }
    case "pip":
      return h("i", { key, class: "pip", "data-tone": node.tone });
    case "button":
      if (inputs) {
        return h("button", {
          key, type: "button", "data-action": "surface.action", "data-target": node.actionId,
          disabled: disabled || actionDisabled || !node.actionId || undefined,
          onClick: () => onAction?.(node.actionId ?? ""),
        }, node.label ?? "");
      }
      return h("button", {
        key, class: "act", "data-action": "extensions.invoke",
        disabled: !node.actionId || undefined,
        onClick: () => onAction?.(node.actionId ?? ""),
      }, node.label ?? "");
    case "divider":
      return h("hr", { key, class: "xv-hr" });
    case "diff_preview":
      return node.diff ? h(SurfaceDiffPreview, { key, diff: node.diff, label: node.label }) : null;
    case "dashboard": {
      const dataset = node.dataset;
      if (!dataset) return null;
      const cell = (v: number | undefined) => (v ?? 0).toLocaleString(undefined, { maximumFractionDigits: 2 });
      return h("div", { key, class: "xv-stack" }, [
        node.label ? h("p", { class: "xv-t", "data-tone": "strong" }, node.label) : null,
        h("div", { class: "rich-table" }, h("table", null, [
          h("thead", null, h("tr", null, [h("th"), ...dataset.series.map((s) => h("th", { key: s.id }, s.unit ? `${s.label} (${s.unit})` : s.label))])),
          h("tbody", null, dataset.categories.map((category, i) => h("tr", { key: category }, [
            h("th", null, category),
            ...dataset.series.map((s) => h("td", { key: s.id }, cell(s.values[i]))),
          ]))),
        ])),
      ]);
    }
    case "comparison":
      if (inputs && node.key) {
        return h(Comparison, {
          key, node, value: values[node.key], disabled,
          change: (val: string | string[]) => emit(node.key!, val),
        });
      }
      return null;
    case "field":
    case "choice_card":
    case "editable_text":
      if (inputs && node.key) {
        return h(SurfaceField, {
          key, node, value: values[node.key], disabled,
          change: (val: unknown) => emit(node.key!, val),
        });
      }
      return null;
    case "map":
      return null;
    default:
      return null;
  }
}

export default defineComponent({
  name: "SurfaceView",
  props: {
    runtime: { type: Object as () => SurfaceRuntime, required: true },
    values: { type: Object as () => Record<string, unknown>, default: () => ({}) },
    disabled: { type: Boolean, default: true },
    inputs: { type: Boolean, default: false },
    actionDisabled: { type: Boolean, default: false },
    onAction: { type: Function as PropType<((id: string) => void) | undefined>, default: undefined },
  },
  emits: ["change"],
  setup(props, { emit }) {
    const onChange = (key: string, val: unknown) => emit("change", key, val);
    return () => h(SurfaceKit, null, {
      default: () => h("div", { class: "xview" }, [
        h("div", { class: "xv-stack" },
          props.runtime.body.map((node, i) =>
            renderNode(node, props.values, onChange, props.inputs, props.disabled, props.actionDisabled, props.onAction, `n${i}`),
          ),
        ),
      ]),
    });
  },
});
</script>
