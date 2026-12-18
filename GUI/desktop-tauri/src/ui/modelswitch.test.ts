import { describe, expect, it, vi } from "vitest";
import { HttpError } from "../port/http_error";
import { switchModel } from "./modelswitch";

const port = (setModel: (ref: string) => Promise<void>) => ({ setModel });
const home = () => ({ setDefaultModel: vi.fn(async () => {}) });

describe("a pick on a host that cannot move the session", () => {
  it("switches the session when the host answers", async () => {
    const h = home();
    const outcome = await switchModel(port(async () => {}), h, "p/m");
    expect(outcome).toBe("switched");
    expect(h.setDefaultModel).not.toHaveBeenCalled();
  });

  it("writes the machine default when the host mounts no switch route", async () => {
    const h = home();
    const refused = port(async () => { throw new HttpError(404, "not found"); });
    const outcome = await switchModel(refused, h, "p/m");
    expect(outcome).toBe("next-session");
    expect(h.setDefaultModel).toHaveBeenCalledWith("p/m");
  });

  it("carries every status that means the route is not there", async () => {
    for (const status of [404, 405, 501]) {
      const h = home();
      const outcome = await switchModel(port(async () => { throw new HttpError(status, "no"); }), h, "p/m");
      expect(outcome).toBe("next-session");
    }
  });

  it("lets a refusal the host did mean reach the caller", async () => {
    const h = home();
    const refused = port(async () => { throw new HttpError(409, "a turn owns that session"); });
    await expect(switchModel(refused, h, "p/m")).rejects.toBeInstanceOf(HttpError);
    expect(h.setDefaultModel).not.toHaveBeenCalled();
  });

  it("lets a transport failure reach the caller", async () => {
    const h = home();
    const dead = port(async () => { throw new Error("unreachable"); });
    await expect(switchModel(dead, h, "p/m")).rejects.toThrow("unreachable");
    expect(h.setDefaultModel).not.toHaveBeenCalled();
  });
});
