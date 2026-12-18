// What picking a model does when the host cannot move a running session.
//
// A kernel that rebuilds a runtime's provider on a pick answers the switch. One
// that fixes the provider when the runtime opens has no route to switch on, and
// its 404/405/501 is the structure that says so — never a sentence to match. The
// pick is still owed: the machine default is what the next session opens on, so
// it is written there and the caller says the session kept its model.

import { HttpError } from "../port/http_error";

export type ModelSwitch = "switched" | "next-session";

export interface ModelPicker {
  setModel(ref: string): Promise<void>;
}

export interface ModelDefault {
  setDefaultModel(ref: string): Promise<void>;
}

const NO_SWITCH_ROUTE = [404, 405, 501];

export async function switchModel(
  port: ModelPicker,
  home: ModelDefault,
  ref: string,
): Promise<ModelSwitch> {
  try {
    await port.setModel(ref);
    return "switched";
  } catch (error) {
    if (!(error instanceof HttpError) || !NO_SWITCH_ROUTE.includes(error.status)) throw error;
    await home.setDefaultModel(ref);
    return "next-session";
  }
}
