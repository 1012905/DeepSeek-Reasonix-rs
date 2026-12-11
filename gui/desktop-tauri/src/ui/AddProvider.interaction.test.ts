// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/vue";
import "./testkit";
import AddProvider from "./AddProvider.vue";
import { MockPort } from "../port/mock";
import { HttpError } from "../port/http_error";
import type { Protocol } from "../port/port";
import type { Port } from "./Providers.vue";
import { boot, STORAGE, t } from "../i18n";

afterEach(() => {
  cleanup();
  localStorage.setItem(STORAGE, "zh");
  boot();
  vi.restoreAllMocks();
});

const CATALOG: Protocol[] = [
  { kind: "openai", discovery: "openai", serverWebSearch: false, reasoningParams: true, effortField: "reasoning_effort", effortUnder: ["openai"] },
  { kind: "responses", discovery: "openai", serverWebSearch: true, reasoningParams: true, effortField: "reasoning.effort", effortUnder: [] },
  { kind: "anthropic", discovery: "anthropic", serverWebSearch: true, reasoningParams: false, effortField: "output_config.effort", effortUnder: ["anthropic"] },
];

// What the kernel answers when the face the dialog reads is not mounted: a
// coded refusal, which is what the port layer keeps on HttpError.
const refusal = () => new HttpError(503, "hub unavailable", { code: "hub.no_runtime_open", error: "no runtime open" });

const dialog = (port: Port) =>
  render(AddProvider, { props: { port, taken: [], known: [], onDone: () => {}, onCancel: () => {} } });

const addButton = () => document.querySelector('[data-action="provider.add"]') as HTMLButtonElement;
const protocolSelect = () => document.querySelector('select[data-value="protocol"]') as HTMLSelectElement | null;
const retryButton = () => document.querySelector('[data-action="provider.protocols-retry"]') as HTMLButtonElement | null;
const alerts = () => screen.getAllByRole("alert");

describe("adding a model source", () => {
  it("says why the protocol list is missing rather than drawing an empty dropdown", async () => {
    const port = new MockPort() as unknown as Port;
    port.protocols = vi.fn(async () => { throw refusal(); });
    dialog(port);

    await waitFor(() => expect(retryButton()).toBeTruthy());
    expect(protocolSelect()).toBeNull();
    expect(alerts().some((el) => el.textContent?.includes(t("kernel.no_session_is_open_yet")))).toBe(true);
    // The code names a state the person can change, so the move that changes it is said too.
    expect(document.body.textContent).toContain(t("onboarding.this_needs_an_open_session"));
    // A button nobody can press has to say what it is waiting for.
    expect(addButton().disabled).toBe(true);
    expect(document.body.textContent).toContain(t("models.a_source_cannot_be_added_until_the"));
  });

  it("reads the protocol list again when asked to retry, and drops the refusal once it answers", async () => {
    const port = new MockPort() as unknown as Port;
    port.protocols = vi.fn().mockRejectedValueOnce(refusal()).mockResolvedValue(CATALOG);
    dialog(port);

    await waitFor(() => expect(retryButton()).toBeTruthy());
    await fireEvent.click(retryButton()!);
    await waitFor(() => expect(protocolSelect()?.querySelectorAll("option").length).toBe(CATALOG.length));
    expect(port.protocols).toHaveBeenCalledTimes(2);
    expect(document.body.textContent).not.toContain(t("models.a_source_cannot_be_added_until_the"));
  });

  it("fills the dropdown from the kernel's catalogue and lets a probed source be saved", async () => {
    const port = new MockPort() as unknown as Port;
    dialog(port);

    await waitFor(() => expect(protocolSelect()?.querySelectorAll("option").length).toBe(CATALOG.length));
    expect(protocolSelect()!.value).toBe("openai");
    expect(addButton().disabled).toBe(true);

    await fireEvent.update(document.querySelector('[data-value="endpoint"]') as HTMLInputElement, "https://api.example.com/v1");
    await fireEvent.click(document.querySelector('[data-action="provider.probe"]') as HTMLButtonElement);

    await waitFor(() => expect(addButton().disabled).toBe(false));
  });
});
