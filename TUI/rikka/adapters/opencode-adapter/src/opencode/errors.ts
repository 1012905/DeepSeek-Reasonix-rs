import {
  errorCode,
  RpcFailure,
  type AdapterError,
  type AdapterErrorCode,
} from "../protocol/index.js";

export function mapErrorCode(error: any): AdapterErrorCode {
  const message = String(error?.message ?? "");
  const status = error?.status;
  const type = String(error?.type ?? "");
  if (status === 401 || /unauthorized|auth/i.test(type)) return "auth";
  if (status === 429 || /rate.?limit|usage.?limit|quota|limit reached/i.test(`${type} ${message}`)) {
    return "rate_limit";
  }
  if (/context.?overflow|too many tokens/i.test(message)) return "context_overflow";
  if (/abort|cancel|interrupt/i.test(message)) return "cancelled";
  if (/tool/i.test(type)) return "tool_failed";
  return "internal";
}

export function apiFailure(error: unknown, session: string, turn?: string): RpcFailure {
  const adapterError: AdapterError = {
    code: mapErrorCode(error),
    message: error instanceof Error ? error.message : String(error),
    retryable: true,
    session,
    ...(turn === undefined ? {} : { turn }),
  };
  return new RpcFailure(errorCode.BUSINESS_ERROR, adapterError.message, { error: adapterError });
}
