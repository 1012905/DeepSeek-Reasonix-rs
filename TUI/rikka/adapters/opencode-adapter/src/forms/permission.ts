import type { PermissionRequest } from "@opencode/client";
import type { UiRequest } from "../protocol/index.js";
import { FormAnswerError } from "./types.js";

export function permissionRequest(request: PermissionRequest): UiRequest {
  const resources = request.resources.length > 0 ? request.resources.join("\n") : "";
  const body = [request.message ?? "", resources].filter((part) => part.length > 0).join("\n\n");
  return {
    id: request.id,
    kind: "approval",
    title: `OpenCode: ${request.action}`,
    body: body || "允许该操作吗？",
    options: [
      {
        id: "once",
        label: "允许一次",
        description: "仅允许本次操作",
        destructive: false,
      },
      {
        id: "always",
        label: "始终允许",
        description: "记住该操作",
        destructive: false,
      },
      {
        id: "reject",
        label: "拒绝",
        description: "拒绝本次操作",
        destructive: true,
      },
    ],
    custom: false,
  };
}

export function permissionDecision(value: unknown): "once" | "always" | "reject" {
  if (value === "once" || value === "always" || value === "reject") return value;
  throw new FormAnswerError("无效的审批选项");
}
