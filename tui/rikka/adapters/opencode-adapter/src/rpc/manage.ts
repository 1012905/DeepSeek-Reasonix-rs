import {
  errorCode,
  invalidParams,
  response,
  RpcFailure,
  type ProviderRemoveParams,
  type ProviderProbeParams,
  type ProviderSaveParams,
} from "../protocol/index.js";
import {
  manageSupport,
  providerProbe,
  providerRemove,
  providerSave,
  providersList,
} from "../opencode/manage.js";
import { ManageError } from "../opencode/provider-config.js";
import type { RequestHandler } from "./index.js";

function businessFailure(error: unknown): never {
  if (error instanceof ManageError) {
    throw new RpcFailure(errorCode.BUSINESS_ERROR, error.message, {
      error: { code: "internal", message: error.message, retryable: false },
    });
  }
  throw error;
}

export const manageHandlers: Record<string, RequestHandler> = {
  "manage.support": (runtime, request) => {
    runtime.writer.send(response(request.id, manageSupport()));
  },
  "providers.list": async (runtime, request) => {
    const result = await providersList(runtime);
    runtime.writer.send(response(request.id, result));
  },
  "provider.save": async (runtime, request) => {
    const params = request.params as unknown as ProviderSaveParams;
    if (params?.provider === undefined || typeof params.provider !== "object") {
      throw invalidParams("provider is required");
    }
    try {
      const result = await providerSave(runtime, params);
      runtime.writer.send(response(request.id, result));
    } catch (error) {
      businessFailure(error);
    }
  },
  "provider.remove": async (runtime, request) => {
    const params = request.params as unknown as ProviderRemoveParams;
    if (typeof params?.id !== "string") throw invalidParams("id is required");
    try {
      await providerRemove(runtime, params);
      runtime.writer.send(response(request.id, null));
    } catch (error) {
      businessFailure(error);
    }
  },
  "provider.probe": async (runtime, request) => {
    const params = request.params as unknown as ProviderProbeParams;
    if (typeof params?.base_url !== "string") throw invalidParams("base_url is required");
    try {
      const result = await providerProbe(runtime, params);
      runtime.writer.send(response(request.id, result));
    } catch (error) {
      businessFailure(error);
    }
  },
  "model.save": () => {
    throw new RpcFailure(
      errorCode.CAPABILITY_UNAVAILABLE,
      "capability `models.edit` is not advertised",
    );
  },
};
