export const JSONRPC_VERSION = "2.0";
export const PROTOCOL = { major: 2, minor: 0 } as const;

export const errorCode = {
  PARSE_ERROR: -32700,
  INVALID_REQUEST: -32600,
  METHOD_NOT_FOUND: -32601,
  INVALID_PARAMS: -32602,
  INTERNAL_ERROR: -32603,
  BUSINESS_ERROR: -32000,
  INCOMPATIBLE_VERSION: -32010,
  CAPABILITY_UNAVAILABLE: -32011,
} as const;

export type RequestId = string;

export interface Request {
  jsonrpc: "2.0";
  id: RequestId;
  method: string;
  params: Record<string, unknown>;
}

export interface Response {
  jsonrpc: "2.0";
  id: RequestId | null;
  result?: unknown;
  error?: RpcErrorBody;
}

export interface Notification {
  jsonrpc: "2.0";
  method: string;
  params: unknown;
}

export interface RpcErrorBody {
  code: number;
  message: string;
  data?: unknown;
}

export type Message = Request | Response | Notification;

export type AdapterErrorCode =
  | "auth"
  | "rate_limit"
  | "context_overflow"
  | "cancelled"
  | "tool_failed"
  | "protocol"
  | "internal";

export interface AdapterError {
  code: AdapterErrorCode;
  message: string;
  retryable: boolean;
  session?: string;
  turn?: string;
}

export class BusinessError extends Error {
  constructor(
    public readonly adapterError: AdapterError,
    public readonly rpcCode: number = errorCode.BUSINESS_ERROR,
  ) {
    super(adapterError.message);
  }
}

export function businessError(
  message: string,
  options: Partial<AdapterError> = {},
  rpcCode: number = errorCode.BUSINESS_ERROR,
): BusinessError {
  return new BusinessError(
    {
      code: options.code ?? "protocol",
      message,
      retryable: options.retryable ?? false,
      ...(options.session === undefined ? {} : { session: options.session }),
      ...(options.turn === undefined ? {} : { turn: options.turn }),
    },
    rpcCode,
  );
}

export function capabilityError(capability: string): BusinessError {
  return businessError(`capability \`${capability}\` is not advertised`, {}, errorCode.CAPABILITY_UNAVAILABLE);
}

export function response(id: RequestId, result: unknown): Response {
  return { jsonrpc: JSONRPC_VERSION, id, result };
}

export function errorResponse(
  id: RequestId | null,
  code: number,
  message: string,
  data?: unknown,
): Response {
  return {
    jsonrpc: JSONRPC_VERSION,
    id,
    error: {
      code,
      message,
      ...(data === undefined ? {} : { data }),
    },
  };
}

export function businessErrorResponse(id: RequestId, error: BusinessError): Response {
  return errorResponse(id, error.rpcCode, error.message, { error: error.adapterError });
}

export function notification(method: string, params: unknown): Notification {
  return { jsonrpc: JSONRPC_VERSION, method, params };
}

export function decode(line: string): Message {
  let value: unknown;
  try {
    value = JSON.parse(line);
  } catch (error) {
    throw new ProtocolDecodeError(String(error));
  }
  if (!isRecord(value)) throw new ProtocolDecodeError("message must be an object");
  if (value.jsonrpc !== JSONRPC_VERSION) throw new ProtocolDecodeError('jsonrpc must be "2.0"');

  if (typeof value.method === "string") {
    const params = value.params;
    if (params !== undefined && !isRecord(params) && !Array.isArray(params)) {
      throw new ProtocolDecodeError("params must be an object or array");
    }
    if (value.id === undefined) {
      return {
        jsonrpc: JSONRPC_VERSION,
        method: value.method,
        params: params ?? {},
      };
    }
    if (typeof value.id !== "string" || value.id.length === 0) {
      throw new ProtocolDecodeError("request id must be a non-empty string");
    }
    return {
      jsonrpc: JSONRPC_VERSION,
      id: value.id,
      method: value.method,
      params: (params ?? {}) as Record<string, unknown>,
    };
  }

  if (isResponseShape(value)) {
    const id = typeof value.id === "string" && value.id.length > 0 ? value.id : null;
    return {
      jsonrpc: JSONRPC_VERSION,
      id,
      ...(value.result === undefined ? {} : { result: value.result }),
      ...(value.error === undefined ? {} : { error: value.error as RpcErrorBody }),
    };
  }

  throw new ProtocolDecodeError("message has neither method nor result/error");
}

export class ProtocolDecodeError extends Error {}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isResponseShape(value: Record<string, unknown>): boolean {
  return value.method === undefined && (value.result !== undefined || value.error !== undefined);
}

/** JSON-RPC 应答通道；由传输层（stdio）实现。 */
export interface ProtocolWriter {
  send(message: Message): void;
  flush(): Promise<void>;
}

/** 携带 JSON-RPC 错误码的可抛出错误，由请求分发统一转成应答。 */
export class RpcFailure extends Error {
  constructor(
    private readonly code: number,
    message: string,
    private readonly data?: unknown,
  ) {
    super(message);
  }

  toResponse(id: string): Response {
    return errorResponse(id, this.code, this.message, this.data);
  }
}

export function invalidParams(message: string): RpcFailure {
  return new RpcFailure(errorCode.INVALID_PARAMS, message);
}
