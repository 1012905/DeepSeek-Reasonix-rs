import { invalidParams, type PromptDelivery } from "../protocol/index.js";

export function requireString(params: unknown, key: string): string {
  const record = params as Record<string, unknown>;
  const value = record?.[key];
  if (typeof value !== "string" || value.length === 0) {
    throw invalidParams(`${key} must be a non-empty string`);
  }
  return value;
}

export function optionalNumber(params: unknown, key: string): number | undefined {
  const record = params as Record<string, unknown>;
  const value = record?.[key];
  if (value === undefined || value === null) return undefined;
  if (typeof value !== "number") throw invalidParams(`${key} must be a number`);
  return value;
}

export function requireNumber(params: unknown, key: string): number {
  const value = optionalNumber(params, key);
  if (value === undefined) throw invalidParams(`${key} is required`);
  return value;
}

export function parseCursor(value: unknown): number | undefined {
  if (value === undefined || value === null) return undefined;
  if (typeof value !== "string") throw invalidParams("cursor must be a string");
  const parsed = Number(value);
  if (!Number.isInteger(parsed) || parsed < 0) throw invalidParams("cursor must be a non-negative integer");
  return parsed;
}

export function parseDelivery(value: unknown): PromptDelivery {
  if (value === "steer" || value === "follow_up" || value === "interrupt") return value;
  throw invalidParams("delivery must be steer, follow_up or interrupt");
}
