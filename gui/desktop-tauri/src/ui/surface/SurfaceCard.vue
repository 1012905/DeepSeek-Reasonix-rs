<script lang="ts">
import { computed, defineComponent, h, type PropType } from "vue";
import { t } from "../../i18n";
import type { Item } from "../../state/session";
import { parseSurface } from "./spec";
import { surfaceOfTool, surfaceActions, surfaceFields, actionSurfaceOfTool } from "./call";
import SurfaceKit from "./SurfaceKit.vue";
import ExtensionView from "../cards/ExtensionView.vue";
import NativeSurface from "./a2ui/NativeSurface.vue";
import NativeAction from "./a2ui/NativeAction.vue";
import type { SurfaceActionPort } from "../../port/surface";

export function surfaceTool(
  tool: import("../../port/wire").Tool,
  running: boolean,
  port?: Partial<SurfaceActionPort & { workspaceImageURL?: (path: string) => string }>,
) {
  const spec = surfaceOfTool(tool);
  if (spec && surfaceActions(spec).length) {
    if (running) return null;
    if (!actionSurfaceOfTool(tool)) return undefined;
    return h(NativeAction, {
      key: tool.id,
      spec,
      callId: tool.id ?? "",
      port: port?.surfaceAction && port.surfaceActionState && port.cancelQueued ? port as SurfaceActionPort : undefined,
    });
  }
  if (spec && surfaceFields(spec).length) return null;
  if (spec && !running && tool.output !== undefined) return h(ExtensionView, { body: spec.body });
  return undefined;
}

export default defineComponent({
  name: "SurfaceCard",
  props: {
    item: { type: Object as () => Extract<Item, { t: "ask" }>, required: true },
    onAnswer: { type: Function as PropType<(itemId: string, id: string, answers: { questionId: string; selected: string[]; value?: Record<string, unknown> }[]) => Promise<void>>, required: true },
  },
  setup(props) {
    const spec = computed(() => parseSurface(props.item.ask.questions[0]?.surface));
    return () => {
      if (!spec.value || props.item.surfaceExpired) {
        return h("div", { class: "restore-notice", role: "status", "data-code": "surface.expired" }, t("chat.this_surface_has_expired_wait"));
      }
      return h(SurfaceKit, null, {
        default: () => h(NativeSurface, {
          key: props.item.ask.id,
          item: props.item,
          spec: spec.value!,
          onAnswer: props.onAnswer,
        }),
      });
    };
  },
});
</script>
