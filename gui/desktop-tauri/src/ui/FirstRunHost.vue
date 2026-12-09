<script lang="ts">
import { defineComponent, h, type PropType } from "vue";
import Onboarding, { type OnboardingStep } from "./Onboarding.vue";
import Welcome from "./Welcome.vue";
import type { HubPort } from "../port/hub";
import type { AgentPort } from "../port/port";

/**
 * Host for the two first-run surfaces: the setup guide (Onboarding) and the
 * already-configured but never-met opening scene (Welcome). The state machine
 * lives in useFirstRun; this component only renders whichever surface the
 * current screen names, with the actions the shell supplies.
 */
export default defineComponent({
  name: "FirstRunHost",
  props: {
    screen: { type: String, required: true },
    hub: { type: Object as () => HubPort, required: true },
    port: { type: Object as () => AgentPort, default: null },
    guideStep: { type: String as () => OnboardingStep, required: true },
    welcomed: { type: Boolean, default: false },
    onDone: { type: Function as PropType<(result: { projectRoot?: string }) => void>, required: true },
    onError: { type: Function as PropType<(e: unknown) => void>, required: true },
    onOpenSettings: { type: Function as PropType<(at?: string) => void>, required: true },
    onDefer: { type: Function as PropType<() => void>, required: true },
    onStart: { type: Function as PropType<() => void>, required: true },
    onSkip: { type: Function as PropType<() => void>, required: true },
  },
  setup(props) {
    return () => [
      props.screen === "guide"
        ? h(Onboarding, {
            hub: props.hub,
            port: props.port,
            initialStep: props.guideStep,
            onDone: props.onDone,
            onError: props.onError,
            onOpenSettings: props.onOpenSettings,
            onDefer: props.onDefer,
          })
        : null,
      props.screen === "welcome"
        ? h(Welcome, {
            seen: props.welcomed,
            onStart: props.onStart,
            onSkip: props.onSkip,
          })
        : null,
    ];
  },
});
</script>
