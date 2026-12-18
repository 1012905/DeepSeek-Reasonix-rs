// @vitest-environment jsdom
import { cleanup, fireEvent, render, waitFor } from "@testing-library/vue";
import { afterEach, describe, expect, it, vi } from "vitest";
import RememberCard from "./RememberCard.vue";
import { HttpError } from "../../port/port";
import type { RememberedFact } from "../../state/session";
import "../testkit";

afterEach(cleanup);

const fact = {
  name: "prefers-tabs", title: "Prefers tabs", description: "", scope: "project", activation: "pinned",
} as unknown as RememberedFact;

// A forget the kernel refuses has to leave the card able to try again, and say
// why: a button latched to "working" with no error and no way back is a silent
// failure, and the person is left with a memory they cannot clear and no account
// of what happened. The sibling memory panel settles both.
describe("forgetting a remembered fact", () => {
  it("gives the button back after a refusal, so the act can be retried", async () => {
    const onForget = vi.fn().mockRejectedValue(new HttpError(500, "held by another window", undefined, true));
    const { container } = render(RememberCard, { props: { m: fact, onForget } });
    const button = container.querySelector<HTMLButtonElement>('[data-action="memory.forget"]')!;
    await fireEvent.click(button);
    await waitFor(() => expect(button.disabled).toBe(false));
    // The refusal is stated rather than swallowed, in the kernel's own words.
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("held by another window");
    await fireEvent.click(button);
    expect(onForget).toHaveBeenCalledTimes(2);
  });

  it("clears the old refusal before asking again", async () => {
    const onForget = vi.fn().mockRejectedValueOnce(new HttpError(409, "gone", { code: "memory.not_found" }, true));
    const { container } = render(RememberCard, { props: { m: fact, onForget } });
    const button = container.querySelector<HTMLButtonElement>('[data-action="memory.forget"]')!;
    await fireEvent.click(button);
    await waitFor(() => expect(button.disabled).toBe(false));
    await fireEvent.click(button);
    await waitFor(() => expect(button.disabled).toBe(false));
    expect(onForget).toHaveBeenCalledTimes(2);
  });
});
