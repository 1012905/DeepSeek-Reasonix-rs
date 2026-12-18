import { readFile } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";

/// opencode clients keep recent/favorite models and per-model variants in `model.json`
/// under the state root.
export function preferencePath(): string {
  const state = process.env.XDG_STATE_HOME || join(homedir(), ".local", "state");
  return join(state, "opencode", "model.json");
}

export interface RecentModel {
  providerID: string;
  id: string;
}

/// Keeps only entries with both `providerID` and `modelID`; unknown fields are ignored.
export function recentModels(document: unknown): RecentModel[] {
  const recent = (document as { recent?: unknown } | null)?.recent;
  if (!Array.isArray(recent)) return [];
  const models: RecentModel[] = [];
  for (const item of recent) {
    if (typeof item !== "object" || item === null) continue;
    const record = item as Record<string, unknown>;
    const providerID = record.providerID;
    const id = record.modelID;
    if (typeof providerID !== "string" || providerID.length === 0) continue;
    if (typeof id !== "string" || id.length === 0) continue;
    models.push({ providerID, id });
  }
  return models;
}

export async function readRecentModels(): Promise<RecentModel[]> {
  try {
    return recentModels(JSON.parse(await readFile(preferencePath(), "utf8")));
  } catch {
    return [];
  }
}
