// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/vue";
import userEvent from "@testing-library/user-event";
import "./testkit";
import Sponsor from "./Sponsor.vue";
import type { AgentPort } from "../port/port";

afterEach(cleanup);

const portWith = (openExternal = vi.fn(async () => {})) => ({ openExternal }) as unknown as Pick<AgentPort, "openExternal">;

describe("sponsor", () => {
  it("states the non-binding terms and keeps the QR codes hidden by default", () => {
    render(Sponsor, { props: { port: portWith() } });
    expect(screen.getByText(/不是合同/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "显示收款码" }).getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByRole("img")).toBeNull();
    expect(screen.getByRole("button", { name: "显示收款码" }).hasAttribute("aria-controls")).toBe(false);
  });

  it("shows the WeChat Pay and Alipay codes on request and hides them again", async () => {
    render(Sponsor, { props: { port: portWith() } });
    const toggle = screen.getByRole("button", { name: "显示收款码" });
    await userEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(document.getElementById(toggle.getAttribute("aria-controls")!)).toBeTruthy();
    const imgs = screen.getAllByRole("img") as HTMLImageElement[];
    expect(imgs.map((i) => i.alt)).toEqual(["微信支付收款码", "支付宝收款码"]);
    for (const img of imgs) expect(img.getAttribute("src")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "收起收款码" }));
    expect(screen.queryByRole("img")).toBeNull();
  });
});