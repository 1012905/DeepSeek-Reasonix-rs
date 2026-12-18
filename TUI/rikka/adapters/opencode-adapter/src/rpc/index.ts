import type { Request } from "../protocol/index.js";
import type { AdapterRuntime } from "../runtime.js";
import { goalHandlers } from "./goal.js";
import { injectHandlers } from "./inject.js";
import { manageHandlers } from "./manage.js";
import { miscHandlers } from "./misc.js";
import { modelHandlers } from "./model.js";
import { promptHandlers } from "./prompt.js";
import { sessionHandlers } from "./session.js";
import { uiHandlers } from "./ui.js";

export type RequestHandler = (runtime: AdapterRuntime, request: Request) => Promise<void> | void;

export const requestHandlers: Record<string, RequestHandler> = {
  ...sessionHandlers,
  ...promptHandlers,
  ...modelHandlers,
  ...uiHandlers,
  ...miscHandlers,
  ...goalHandlers,
  ...manageHandlers,
  ...injectHandlers,
};
