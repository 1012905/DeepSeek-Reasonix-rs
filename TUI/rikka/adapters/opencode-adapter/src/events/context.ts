import type { OpenCodeClient } from "@opencode/client";
import type { AnyOpenCodeEvent } from "../opencode/connection.js";
import type { AdapterRuntime } from "../runtime.js";
import type { SessionState } from "../sessions/state.js";

export interface EventContext {
  runtime: AdapterRuntime;
  session: string;
  state: SessionState;
  client: OpenCodeClient;
  event: AnyOpenCodeEvent;
  data: any;
}

export type EventHandler = (context: EventContext) => Promise<void> | void;
