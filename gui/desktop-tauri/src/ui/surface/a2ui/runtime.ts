import type { ExtensionViewNode } from "../../../port/wire";
import { validSurfaceValue } from "../spec";

export interface SurfaceFieldEntry {
  node: ExtensionViewNode;
  key: string;
  id: string;
}

export interface SurfaceRuntime {
  body: ExtensionViewNode[];
  fields: SurfaceFieldEntry[];
  values: Record<string, unknown>;
  answers(): { values: Record<string, unknown>; valid: boolean };
  setAnswers(values: Record<string, unknown>): void;
}

export function createSurfaceRuntime(body: ExtensionViewNode[], restored?: Record<string, unknown>): SurfaceRuntime {
  const fields: SurfaceFieldEntry[] = [];
  const walk = (nodes: ExtensionViewNode[]) => {
    for (const node of nodes) {
      if (node.field && node.key) fields.push({ node, key: node.key, id: `f${fields.length}` });
      if (node.children) walk(node.children);
    }
  };
  walk(body);

  const values: Record<string, unknown> = {};
  for (const f of fields) {
    const value = restored
      ? Object.hasOwn(restored, f.key) ? restored[f.key] : undefined
      : f.node.field!.default;
    if (value !== undefined) values[f.key] = value;
  }

  return {
    body,
    fields,
    values,
    answers() {
      const out: Record<string, unknown> = Object.create(null);
      let valid = true;
      for (const f of fields) {
        let value = Object.hasOwn(values, f.key) ? values[f.key] : undefined;
        if (f.node.field!.type === "number") value = value === "" || value === undefined ? undefined : Number(value);
        if (value === undefined) {
          if (f.node.field!.required) valid = false;
        } else {
          out[f.key] = value;
          if (!validSurfaceValue(f.node.field!, value)) valid = false;
        }
      }
      return { values: out, valid };
    },
    setAnswers(restored: Record<string, unknown>) {
      for (const f of fields) {
        if (Object.hasOwn(restored, f.key)) values[f.key] = restored[f.key];
      }
    },
  };
}
