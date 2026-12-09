import { computed, ref, type ComputedRef, type Ref } from "vue";
import type { AgentPort, ProviderSetup } from "../port/port";
import type { RuntimeView } from "../port/hub";
import { useFirstRunRead, useLaunchHealth } from "./launchhealth";
import { firstRunScreen } from "./firstRunScreen";
import type { OnboardingStep } from "./Onboarding.vue";

/**
 * First-run state machine lifted out of App.vue: whether the machine needs
 * setup, whether the person has been welcomed, the deferred/forced guide state,
 * and the steps that finish, defer or reopen the guide.
 *
 * The composable owns the boot-time setup reads; the shell hands it the port it
 * reads through, plus the refresh/new-conversation and settings actions the
 * guide's completion path reaches for.
 */
export interface FirstRunActions {
  /** Re-read runtimes and tree after the guide ends. */
  refresh: () => Promise<void>;
  /** Open a new conversation, optionally in a project root. */
  startConversation: (root?: string) => Promise<void>;
  /** Record an error through the window's toast channel. */
  onError: (e: unknown) => void;
  /** Open the settings sheet at an optional anchor. */
  openSettings: (at?: string) => void;
  /** Open runtimes, so the guide can tell whether a conversation already exists. */
  runtimes: Ref<RuntimeView[]>;
}

export function useFirstRun(
  machinePort: ComputedRef<AgentPort | null>,
  actions: FirstRunActions,
) {
  // The guide runs before the window has a pane, so it is handed the window's
  // own port rather than a pane's: the welcome flag and the model-service read
  // belong to this machine, and there is no session yet to ask.
  const guidePort = ref<AgentPort | null>(null);
  // The welcome scene asked to open the guide; the person put the guide off for
  // this launch. Both are memory-only: the next start asks the machine again.
  const forceGuide = ref(false);
  const deferred = ref(false);
  const welcomeSeen = ref<boolean | undefined>(undefined);
  // The raw host setup answer: an object when the host answered, null when it
  // could not be reached, 404'd, or the body would not parse.
  const setupState = ref<ProviderSetup | null | undefined>(undefined);
  // The final setup verdict. When the host answers, its verdict wins; when it
  // cannot answer, the model list falls back to: an empty or unavailable list
  // means nothing is configured yet, so the guide still has to run.
  const setupRequired = ref<boolean | undefined>(undefined);
  // Which guide step to open on: the normal flow starts at the welcome, while
  // the failure card's "configure model" jumps straight to connect.
  const guideStep = ref<OnboardingStep>("welcome");

  const firstSettled = computed(() => welcomeSeen.value !== undefined && setupRequired.value !== undefined);
  const screen = computed(() => firstRunScreen({
    settled: firstSettled.value,
    deferred: deferred.value,
    setupRequired: setupRequired.value === true,
    forceGuide: forceGuide.value,
    welcomed: welcomeSeen.value === true,
  }));

  /** The host could not answer setup, so read the model list instead. An empty
   *  or unavailable list means no model is configured yet; a populated list
   *  means the machine is usable. */
  async function applySetupFallback(): Promise<void> {
    const port = machinePort.value;
    if (!port) {
      setupRequired.value = true;
      return;
    }
    try {
      const list = await port.models();
      setupRequired.value = list.length === 0;
    } catch {
      setupRequired.value = true;
    }
  }

  /** The failure card's way back to onboarding: open the guide straight on the
   *  connect step, where the person adds a model service. */
  function openGuideForSetup() {
    deferred.value = false;
    guideStep.value = "connect";
    forceGuide.value = true;
  }

  /** Put the guide off for this launch: the deferred branch in firstRunScreen
   *  lands on the application without waiting for a configured provider. */
  function deferGuide() {
    deferred.value = true;
    welcomeSeen.value = true;
    forceGuide.value = false;
  }

  /** The guide's settings route: put the guide off, then open the sheet. */
  function openGuideSettings(at?: string) {
    deferred.value = true;
    actions.openSettings(at);
  }

  /** The welcome scene's "open the guide" path. */
  function startGuide() {
    forceGuide.value = true;
  }

  /** Re-read the host's setup verdict after the guide ends. The boot-time read
   *  answers once at mount; a guide that just saved a provider has to be judged
   *  against the fresh answer, or a now-configured machine lands back here. */
  async function refreshSetup(): Promise<void> {
    const port = machinePort.value;
    if (!port) {
      setupRequired.value = true;
      return;
    }
    try {
      const v = await port.providerSetup();
      setupState.value = v;
      if (v) {
        setupRequired.value = v.required;
        return;
      }
      await applySetupFallback();
    } catch {
      await applySetupFallback();
    }
  }

  /** The guide is over. It may have opened a project, which is a runtime this
   *  window did not have before, so the list is re-read rather than trusted. */
  async function finishGuide(result: { projectRoot?: string }): Promise<void> {
    forceGuide.value = false;
    deferred.value = false;
    welcomeSeen.value = true;
    await actions.refresh();
    await refreshSetup();
    if (result.projectRoot && actions.runtimes.value.length === 0) {
      await actions.startConversation(result.projectRoot);
    }
  }

  // The guide is a first-run question this machine answers, so it is asked once
  // at mount rather than on every tree change. A machine that cannot answer is
  // treated as one that has been here before: the sequence must never be what
  // stands between someone and their session.
  useFirstRunRead(machinePort, (v) => {
    setupState.value = v;
    if (v) {
      setupRequired.value = v.required;
      return;
    }
    void applySetupFallback();
  }, (seen) => { welcomeSeen.value = seen; });
  useLaunchHealth(machinePort, setupState, welcomeSeen);

  return {
    screen,
    guidePort,
    forceGuide,
    deferred,
    welcomeSeen,
    setupState,
    setupRequired,
    guideStep,
    finishGuide,
    deferGuide,
    openGuideForSetup,
    openGuideSettings,
    startGuide,
    setGuidePort: (port: AgentPort | null) => { guidePort.value = port; },
  };
}
