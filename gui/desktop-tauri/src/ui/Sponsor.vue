<script setup lang="ts">
import { ref } from "vue";
import { t } from "../i18n";
import type { AgentPort } from "../port/port";
import wechatSrc from "../assets/wechat-pay.jpg";
import alipaySrc from "../assets/alipay.jpg";

defineProps<{ port: Pick<AgentPort, "openExternal"> }>();
const qr = ref(false);
</script>

<template>
  <div class="spon">
    <p class="spon-note">{{ t("feedback.if_reasonix_has_saved_you") }}</p>
    <div class="spon-acts">
      <button type="button" class="btn sm" data-action="sponsor.qr" :aria-expanded="qr" :aria-controls="qr ? 'spon-qr' : undefined" @click="qr = !qr">
        {{ qr ? t("feedback.hide_payment_qr_codes") : t("feedback.show_payment_qr_codes") }}
      </button>
    </div>
    <div v-if="qr" id="spon-qr" class="spon-qr">
      <figure>
        <img :src="wechatSrc" :alt="t('feedback.wechat_pay_qr_code')" width="180" />
        <figcaption>{{ t("feedback.wechat_pay") }}</figcaption>
      </figure>
      <figure>
        <img :src="alipaySrc" :alt="t('feedback.alipay_qr_code')" width="180" />
        <figcaption>{{ t("feedback.alipay") }}</figcaption>
      </figure>
    </div>
  </div>
</template>