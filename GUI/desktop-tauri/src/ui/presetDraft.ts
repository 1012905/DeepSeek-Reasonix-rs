import { toRaw } from "vue";
import { t } from "../i18n";
import { COMPOSITION_KINDS, type AgentComposition, type AgentPresetCatalog, type CompositionKind } from "../port/composition";

// A catalog read lives inside a `ref`, so its definition reaches here as a reactivity proxy, and
// the structured clone algorithm refuses to copy a Proxy at all. Unwrapping first is the only way
// this copy can be made without inventing a second clone.
export const cloneComposition = (source: AgentComposition): AgentComposition => structuredClone(toRaw(source));

export function newPreset(base: AgentComposition, catalog: AgentPresetCatalog, copy: boolean): AgentComposition {
  const ids = new Set(catalog.presets.map(v => v.definition.id));
  let id = "user:custom";
  let n = 1;
  while (ids.has(id)) id = `user:custom-${n++}`;
  return {
    ...cloneComposition(base), id,
    name: copy ? `${base.id.startsWith("builtin:") ? t(base.name) : base.name} ${t("persona.copy")}` : "",
    description: copy ? base.id.startsWith("builtin:") ? t(base.description) : base.description : "",
  };
}

// Two presets are the same when their data is, whichever side reactivity happens to be wrapping.
// A JSON round-trip cannot say that: it serialises the proxy's bookkeeping rather than the record,
// and a single missing key reads as a change the person never made.
function sameData(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (typeof a !== typeof b || a === null || b === null || typeof a !== "object") return false;
  const left = toRaw(a) as Record<string, unknown>;
  const right = toRaw(b) as Record<string, unknown>;
  const keys = Object.keys(left);
  return keys.length === Object.keys(right).length && keys.every((key) => sameData(left[key], right[key]));
}

export const samePreset = (a: AgentComposition, b: AgentComposition) => sameData(a, b);

export const KIND_LABELS: Record<CompositionKind, string> = {
  tools: "common.tool",
  skills: "settings.skills",
  mcp: "persona.mcp_servers",
  extensions: "ext.extension",
  hooks: "persona.automation_hooks",
  commands: "persona.slash_commands",
};

const differs = (a: unknown, b: unknown) => !sameData(a, b);

/** Which parts of a preset the draft moved away from the saved one, worded the
 *  way the editor words them, so leaving can say what would be lost. */
export function presetChanges(draft: AgentComposition, saved: AgentComposition): string[] {
  const out: string[] = [];
  if (draft.name !== saved.name || draft.description !== saved.description) out.push(t("persona.preset_name"));
  if (differs(draft.persona, saved.persona)) out.push(t("persona.persona_and_instructions"));
  for (const kind of COMPOSITION_KINDS) {
    if (differs(draft[kind], saved[kind])) out.push(t("persona.n_kind_items", { kind: t(KIND_LABELS[kind]), n: draft[kind].members.length }));
  }
  return out;
}
