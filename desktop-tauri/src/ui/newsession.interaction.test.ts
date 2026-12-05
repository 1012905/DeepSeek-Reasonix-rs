// @vitest-environment jsdom
//
// Regression for the "new session leaves an empty shell with no composer"
// defect. Opening a conversation must mount the composer, a submitted message
// must reach the (mocked) backend, and a refused open must show the diagnosable
// reason with a retry instead of a blank shell. The new-conversation and resume
// opens write through the same failure record in App.vue, so one suite covers
// both.
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { mount, type VueWrapper } from "@vue/test-utils";
import { nextTick } from "vue";
import "./testkit";
import App from "./App.vue";
import { MockHub } from "../port/mock_hub";
import type { HubPort, RuntimeView } from "../port/hub";
import type { AgentPort, ChipCall, Queued } from "../port/port";
import { HttpError } from "../port/http_error";
import { boot, STORAGE } from "../i18n";

const opened: VueWrapper[] = [];
afterEach(() => {
  while (opened.length > 0) opened.pop()?.unmount();
  localStorage.removeItem(STORAGE);
  sessionStorage.removeItem("rx-active-pane");
  boot();
});

const settle = async (times = 10) => {
  for (let i = 0; i < times; i++) await nextTick();
};

beforeEach(() => {
  localStorage.setItem(STORAGE, "zh");
  boot();
});

function mountApp(hub: HubPort) {
  const wrapper = mount(App, { props: { hub }, attachTo: document.body });
  opened.push(wrapper);
  return wrapper;
}

// Records what each pane's port was asked to submit, so a turn that reached the
// mocked backend is observable without unfolding the transcript's folds.
class RecordingHub extends MockHub {
  readonly submits: string[] = [];

  portFor(rt: RuntimeView): AgentPort {
    const port = super.portFor(rt);
    const base = port.submit.bind(port);
    port.submit = (text: string, chips?: ChipCall): Promise<Queued | void> => {
      this.submits.push(text);
      return base(text, chips);
    };
    return port;
  }
}

// Fails the first open, then answers normally: the empty-state card must carry
// the reason and a retry that recovers, rather than leaving a dead shell.
class FlakyHub extends MockHub {
  private fails: number;

  constructor(fails: number) {
    super(0);
    this.fails = fails;
  }

  async open(req: { root?: string; sessionPath?: string; agentComposition?: string }) {
    if (this.fails > 0) {
      this.fails -= 1;
      throw new HttpError(409, "no workspace to open in", { code: "workspace.none" });
    }
    return super.open(req);
  }
}

const composerBox = (wrapper: VueWrapper) => wrapper.find('textarea[role="combobox"]');

describe("opening a conversation", () => {
  it("mounts the composer after a new session opens", async () => {
    const hub = new RecordingHub(0);
    const wrapper = mountApp(hub as unknown as HubPort);
    await settle();
    expect(wrapper.findAll("section.pane")).toHaveLength(0);

    await wrapper.get('[data-action="session.new"]').trigger("click");
    await settle();

    expect(wrapper.findAll("section.pane")).toHaveLength(1);
    expect(composerBox(wrapper).exists()).toBe(true);
  });

  it("sends the submitted message to the backend through the new session", async () => {
    const hub = new RecordingHub(0);
    const wrapper = mountApp(hub as unknown as HubPort);
    await settle();

    await wrapper.get('[data-action="session.new"]').trigger("click");
    await settle();

    const box = composerBox(wrapper);
    await box.setValue("把仓库里失败的测试跑一遍");
    await box.trigger("keydown", { key: "Enter" });
    await settle();

    expect(hub.submits).toContain("把仓库里失败的测试跑一遍");
    expect(composerBox(wrapper).exists()).toBe(true);
  });

  it("shows the refused-open reason with a retry, and recovers when retried", async () => {
    const hub = new FlakyHub(1);
    const wrapper = mountApp(hub as unknown as HubPort);
    await settle();

    await wrapper.get('[data-action="session.new"]').trigger("click");
    await settle();

    const failure = wrapper.find('[data-open-failure]');
    expect(failure.exists()).toBe(true);
    // The coded refusal resolves to its window-language wording, not a blank.
    expect(failure.text()).toContain("还没有文件夹");
    const retry = failure.find('[data-action="session.retry"]');
    expect(retry.exists()).toBe(true);

    await retry.trigger("click");
    await settle();

    expect(wrapper.findAll("section.pane")).toHaveLength(1);
    expect(composerBox(wrapper).exists()).toBe(true);
  });
});
