// @vitest-environment jsdom
import { describe, expect, it, vi } from "vitest";
import HTML from "../index.html?raw";

const script = new DOMParser().parseFromString(HTML, "text/html").querySelector("script")!.textContent!;

function boot(search: string, base?: string) {
  let resolve!: (response: { ok: boolean }) => void;
  const response = new Promise<{ ok: boolean }>((yes) => { resolve = yes; });
  const fetch = vi.fn((_url: string, _options?: unknown) => response);
  const context = {
    window: null as unknown,
    __rxAuth: undefined as Promise<void> | undefined,
    __rxRemoteAuthState: undefined as string | undefined,
    __rxRemoteBootstrap: null as unknown,
    fetch,
    location: { hash: "", pathname: "/", search, reload: vi.fn() },
    history: { replaceState: vi.fn() },
    localStorage: { getItem: () => null },
    document: { documentElement: { dataset: {}, lang: "" } },
    navigator: { language: "en" },
    performance: { mark: vi.fn() },
    URLSearchParams,
  };
  context.window = context;
  const source = base === undefined ? script : script.replace("%VITE_REMOTE_AUTH_URL%", base);
  new Function(...Object.keys(context), source)(...Object.values(context));
  return { context, fetch, resolve };
}

describe("remote grant bootstrap", () => {
  it("skips the grant and marks the state unavailable when no base is configured", () => {
    const page = boot("?device=abc123");
    expect(page.fetch).not.toHaveBeenCalled();
    expect(page.context.__rxRemoteBootstrap).toBeNull();
    expect(page.context.__rxRemoteAuthState).toBe("unavailable");
  });

  it("does not dial without a device parameter", () => {
    const page = boot("");
    expect(page.fetch).not.toHaveBeenCalled();
    expect(page.context.__rxRemoteAuthState).toBe("unavailable");
  });

  it("fires the grant against the configured base when one is set", () => {
    const page = boot("?device=abc123", "https://auth.example.com/");
    expect(page.fetch).toHaveBeenCalledOnce();
    expect(page.fetch).toHaveBeenCalledWith("https://auth.example.com/me/remote-grants", {
      method: "POST",
      credentials: "include",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ targetDeviceId: "abc123", scopes: ["desktop"] }),
    });
    expect(page.context.__rxRemoteAuthState).toBe("pending");
  });
});
