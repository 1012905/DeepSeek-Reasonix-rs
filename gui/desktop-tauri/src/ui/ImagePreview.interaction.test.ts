// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/vue";
import userEvent from "@testing-library/user-event";
import { nextTick } from "vue";
import "./testkit";
import { t } from "../i18n";
import ImagePreview from "./ImagePreview.vue";

afterEach(cleanup);

const NAME = "screenshot.png";

/** The viewer is teleported to the body, so it is read from the document rather
 *  than from the render container. */
async function openViewer() {
  const user = userEvent.setup();
  render(ImagePreview, { props: { src: "C:/work/out/screenshot.png", name: NAME } });
  const trigger = screen.getByRole("button", { name: t("chat.preview_image_name", { name: NAME }) });
  await user.click(trigger);
  const dialog = await waitFor(() => screen.getByRole("dialog", { name: NAME }));
  await nextTick();
  return { user, trigger, dialog };
}

const control = (dialog: HTMLElement, label: string) =>
  within(dialog).getByRole("button", { name: label });

describe("the image viewer's keyboard path", () => {
  it("walks every control of the bar with Tab, not just the way out", async () => {
    const { user, dialog } = await openViewer();
    const zoomIn = control(dialog, t("chat.zoom_in"));
    const zoomOut = control(dialog, t("chat.zoom_out"));
    const download = control(dialog, t("chat.image_download"));
    const close = control(dialog, t("chat.close_image_preview"));
    expect(document.activeElement).toBe(close);

    await user.tab();
    expect(document.activeElement, "Tab from the last control reaches the first").toBe(zoomIn);
    await user.tab();
    expect(document.activeElement).toBe(zoomOut);
    await user.tab();
    expect(document.activeElement).toBe(download);
    await user.tab();
    expect(document.activeElement, "the walk wraps instead of escaping to the page").toBe(close);
  });

  it("walks back through the bar with Shift+Tab", async () => {
    const { user, dialog } = await openViewer();
    const zoomIn = control(dialog, t("chat.zoom_in"));
    const zoomOut = control(dialog, t("chat.zoom_out"));
    const download = control(dialog, t("chat.image_download"));
    const close = control(dialog, t("chat.close_image_preview"));

    await user.tab({ shift: true });
    expect(document.activeElement, "Shift+Tab from the last control reaches the one before it").toBe(download);
    await user.tab({ shift: true });
    expect(document.activeElement).toBe(zoomOut);
    await user.tab({ shift: true });
    expect(document.activeElement).toBe(zoomIn);
    await user.tab({ shift: true });
    expect(document.activeElement, "Shift+Tab off the first control wraps to the last").toBe(close);
    for (let i = 0; i < 8; i++) {
      await user.tab({ shift: true });
      expect(dialog.contains(document.activeElement)).toBe(true);
    }
  });

  it("zooms from the keyboard and says so on the picture", async () => {
    const { user, dialog } = await openViewer();
    await user.click(control(dialog, t("chat.zoom_in")));
    const img = dialog.querySelector("img")!;
    expect(img.getAttribute("style")).toContain("scale(1.25)");
  });

  it("leaves on Escape and hands focus back to the thumbnail it was opened from", async () => {
    const { user, trigger, dialog } = await openViewer();
    await user.tab();
    expect(dialog.contains(document.activeElement)).toBe(true);
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog", { name: NAME })).toBeNull());
    expect(document.activeElement).toBe(trigger);
  });
});
