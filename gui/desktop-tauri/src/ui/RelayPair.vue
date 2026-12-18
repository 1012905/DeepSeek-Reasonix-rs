<script setup lang="ts">
import { onBeforeUnmount, ref } from "vue";
import { t } from "../i18n";
import { reason } from "../i18n/kernel";
import type { HubPort } from "../port/hub";
import { failureView } from "../port/cloud_failure";
import { onRelayEnded, redeemAndConnect, relayBase, RelayLinkError } from "../port/relay_cloud";
import App from "./App.vue";

const SAID: Record<RelayLinkError["kind"] | "throttled" | "timeout", string> = {
  invalid_code: "relay.err_invalid_code",
  offline: "relay.err_offline",
  protocol: "relay.err_protocol",
  ended: "relay.err_ended",
  throttled: "kernel.too_many_pairing_attempts",
  timeout: "relay.err_protocol",
};

// A relay that throttled this page and a relay that refused the code answer
// with one identical body, by design, so the wait is counted here: what a 429
// asked for, or one step per refusal in a row.
const HOLD_STEP_S = 5;
const HOLD_CAP_S = 60;

// `notice` is a refusal this page was opened by — a device whose pairing is
// gone — said once above the form that answers it.
const props = defineProps<{ notice?: string }>();

const code = ref("");
const busy = ref(false);
const hub = ref<HubPort | null>(null);
const failure = ref<RelayLinkError["kind"] | "throttled" | "timeout" | "">("");
const other = ref(props.notice ?? "");
const held = ref(0);
let stop: (() => void) | null = null;
let refused = 0;
let ticking: ReturnType<typeof setInterval> | undefined;

// redeemAndConnect routes same-origin fetch through the link it opens, so an
// attempt after that link ended would redeem through the session that is gone.
// Each attempt therefore starts from this page's own fetch.
const networkFetch = globalThis.fetch;

// The hold runs on the button, not on the sentence: a number that changed each
// second inside a live region would be read out each second.
function hold(seconds: number): void {
  held.value = Math.max(Math.ceil(seconds), 0);
  if (ticking) clearInterval(ticking);
  ticking = undefined;
  if (held.value <= 0) return;
  ticking = setInterval(() => {
    held.value -= 1;
    if (held.value <= 0 && ticking) { clearInterval(ticking); ticking = undefined; }
  }, 1000);
}

function say(error: unknown): void {
  if (error instanceof RelayLinkError) {
    other.value = "";
    const detail = error.failure;
    if (detail?.code === "rate_limited") {
      refused += 1;
      failure.value = "throttled";
      hold(failureView(detail).waitS || Math.min(refused * HOLD_STEP_S, HOLD_CAP_S));
      return;
    }
    refused = 0;
    // The port hands "unknown" to one thing only: a socket the relay opened and
    // nobody answered. That is the handshake failing, not the network.
    failure.value = detail?.code === "unknown" ? "timeout" : error.kind;
    return;
  }
  failure.value = "";
  other.value = reason(error);
}

function type(event: Event): void {
  const input = event.target as HTMLInputElement;
  const next = input.value.replace(/\D/g, "").slice(0, 6);
  code.value = next;
  // A key that is not a digit is dropped from the model and from the box alike,
  // or the field would show a code the page will not send.
  input.value = next;
}

async function submit(): Promise<void> {
  if (busy.value || held.value > 0) return;
  busy.value = true;
  failure.value = "";
  other.value = "";
  try {
    globalThis.fetch = networkFetch;
    const opened = await redeemAndConnect(relayBase(), code.value);
    stop?.();
    stop = onRelayEnded((end) => close(end.kind));
    hub.value = opened;
    refused = 0;
    hold(0);
  } catch (error) {
    say(error);
  } finally {
    busy.value = false;
  }
}

function close(kind: RelayLinkError["kind"]): void {
  hub.value = null;
  code.value = "";
  failure.value = kind;
  other.value = "";
}

onBeforeUnmount(() => {
  stop?.();
  if (ticking) clearInterval(ticking);
});
</script>

<template>
  <App v-if="hub" :hub="hub" />
  <p v-if="hub" class="sr-only" role="status" aria-live="polite">{{ t("relay.connected") }}</p>

  <div v-else class="askveil">
    <form class="askcard" aria-labelledby="relay-pair-t" @submit.prevent="submit">
      <h2 id="relay-pair-t">{{ t("relay.pair_title") }}</h2>
      <p class="h">{{ t("relay.pair_hint") }}</p>
      <input
        id="relay-code"
        data-action="relay.connect"
        inputmode="numeric"
        pattern="[0-9]*"
        maxlength="6"
        autocomplete="one-time-code"
        autofocus
        :value="code"
        :aria-label="t('relay.code_label')"
        :placeholder="t('relay.code_placeholder')"
        @input="type"
      />
      <p v-if="busy" class="h" role="status" aria-live="polite">{{ t("relay.connecting") }}</p>
      <div v-if="failure || other" class="errbar" role="alert">
        <span>{{ failure ? t(SAID[failure]) : other }}</span>
      </div>
      <div class="askact">
        <button
          type="submit"
          data-go
          :disabled="busy || held > 0"
        >{{ held > 0 ? t("{action}（{n}）", { action: t("relay.connect"), n: held }) : t("relay.connect") }}</button>
      </div>
    </form>
  </div>
</template>
