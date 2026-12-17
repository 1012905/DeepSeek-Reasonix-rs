import type { ModelInfo, OpenCodeClient } from "@opencode/client";
import { invalidParams } from "../protocol/index.js";
import { baseModel, type ModelRef } from "../sessions/state.js";
import { readRecentModels } from "./preferences.js";

export interface ModelLocation {
  directory: string;
}

export function parseOptionalModel(value: string | undefined): ModelRef | undefined {
  if (value === undefined || value.length === 0) return undefined;
  return parseModelRef(value);
}

export function parseModelRef(value: string): ModelRef {
  const providerEnd = value.indexOf("/");
  if (providerEnd <= 0) throw invalidParams(`model \`${value}\` must be \`provider/model\``);
  const variantStart = value.indexOf("#", providerEnd + 1);
  const id = value.slice(providerEnd + 1, variantStart === -1 ? undefined : variantStart);
  if (id.length === 0) throw invalidParams(`model \`${value}\` must be \`provider/model\``);
  if (variantStart === -1) return { providerID: value.slice(0, providerEnd), id };
  const variant = value.slice(variantStart + 1);
  if (variant.length === 0) throw invalidParams(`model \`${value}\` has an empty variant`);
  return { providerID: value.slice(0, providerEnd), id, variant };
}

export async function catalog(
  client: OpenCodeClient,
  location: ModelLocation,
): Promise<ModelInfo[]> {
  const listed = await client.model.list({ location });
  return listed.data ?? [];
}

/// Mirrors how opencode resolves the model of a new session:
/// configured `model` > most recent (`model.json`, restricted to models available here)
/// > server default (`/api/model/default`).
export async function defaultModel(
  client: OpenCodeClient,
  location: ModelLocation,
  catalog: ModelInfo[],
  log: (message: string) => void,
): Promise<ModelRef | undefined> {
  const available = catalog.filter(
    (model) => model.enabled && (model.type === undefined || model.type === "chat"),
  );
  const usable = (model: ModelRef | undefined) =>
    model !== undefined &&
    available.some((entry) => entry.providerID === model.providerID && entry.id === model.id);

  const configured = await configuredModel(client, location, log);
  if (usable(configured)) return baseModel(configured!);

  for (const recent of await readRecentModels()) {
    if (usable(recent)) return baseModel(recent);
  }

  try {
    const result = await client.model.default({ location });
    if (result.data) return baseModel({ providerID: result.data.providerID, id: result.data.id });
  } catch (error) {
    log(`model.default failed: ${String(error)}`);
  }
  return undefined;
}

async function configuredModel(
  client: OpenCodeClient,
  location: ModelLocation,
  log: (message: string) => void,
): Promise<ModelRef | undefined> {
  try {
    const entries = await client.config.get({ location });
    const entry = [...entries]
      .reverse()
      .find((item) => item.type === "document" && item.info.model !== undefined);
    const value = entry?.type === "document" ? entry.info.model : undefined;
    if (value === undefined) return undefined;
    if (typeof value === "string") return parseOptionalModel(value);
    return {
      providerID: value.providerID,
      id: value.model,
      ...(value.variant === undefined ? {} : { variant: value.variant }),
    };
  } catch (error) {
    log(`config.get failed: ${String(error)}`);
    return undefined;
  }
}
