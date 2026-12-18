import type { TokenUsageInfo, Usage } from "../protocol/index.js";

export function zeroUsage(): Usage {
  return {
    input_tokens: 0,
    cache_hit_tokens: 0,
    cache_miss_tokens: 0,
    output_tokens: 0,
  };
}

export function addUsage(usage: Usage, tokens: TokenUsageInfo): void {
  usage.input_tokens += tokens.input + tokens.cache.read + tokens.cache.write;
  usage.cache_hit_tokens = (usage.cache_hit_tokens ?? 0) + tokens.cache.read;
  usage.cache_miss_tokens =
    (usage.cache_miss_tokens ?? 0) + tokens.input + tokens.cache.write;
  usage.output_tokens += tokens.output + tokens.reasoning;
}

export function hasUsage(usage: Usage): boolean {
  return usage.input_tokens > 0 || usage.output_tokens > 0 || (usage.cost_usd ?? 0) > 0;
}
