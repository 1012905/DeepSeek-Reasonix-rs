export function formatCount(value: number): string {
  if (value >= 1_000_000) return trim(value / 1_000_000, "m");
  if (value >= 1_000) return trim(value / 1_000, "k");
  return String(value);
}

function trim(value: number, unit: string): string {
  return `${value.toFixed(1).replace(/\.0$/, "")}${unit}`;
}
