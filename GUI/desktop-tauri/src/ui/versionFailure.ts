import { t } from "../i18n";
import type { UpdateProgress } from "../port/port";

// What a failed move means and what to do about it, keyed by the code the step
// that failed attached. The kernel's own sentence rides along as detail: it is
// what a bug report needs, and not what a person reads first.
export type FailureCopy = { title: string; why: string; manual: boolean };

// A chain re-signed by a CA installed on this machine. Retrying presents it
// again, so this is the only catalog failure that is not a network condition.
const untrustedCatalog = (): FailureCopy => ({
  title: t("about.the_certificate_for_the_version"),
  why: t("about.a_local_proxy_intercepted_the"),
  manual: true,
});

export function failureCopy(p: UpdateProgress, current: string): FailureCopy {
  const v = p.version;
  switch (p.code) {
    case "update.catalog_unreachable":
      return { title: t("about.could_not_read_the_release", { v }), why: t("about.the_version_index_cannot_be"), manual: true };
    case "update.catalog_tls_untrusted":
      return untrustedCatalog();
    // A release the publisher pulled is not coming back, so this is the one
    // refusal a retry cannot fix — and the hand path would fetch the very build
    // that was withdrawn. Only the next row down works.
    case "update.withdrawn":
      return { title: t("about.switching_to_v_failed", { v }), why: t("about.pick_a_version_below"), manual: false };
    // The refusal above rests on the index having said so. Here the read is what
    // failed, so nothing is known about the release and the failure is this
    // machine's, not the publisher's: a retry is the fix once the index answers, and
    // the hand path stays offered — hiding it would quietly settle the question the
    // kernel refused to answer, and mark a live release as one being retired.
    case "update.withdrawal_unconfirmed":
      return { title: t("about.could_not_confirm_whether_v", { v }), why: t("about.the_published_index_did_not"), manual: true };
    case "update.download_failed":
      return { title: t("about.downloading_v_was_interrupted", { v }), why: t("about.the_connection_dropped_or_timed"), manual: false };
    case "update.download_stalled":
      return { title: t("about.downloading_v_got_stuck", { v }), why: t("about.the_download_connection_delivered_nothing"), manual: true };
    case "update.signature_invalid":
      return { title: t("about.v_failed_its_signature_check", { v }), why: t("about.the_downloaded_file_does_not"), manual: false };
    case "update.disk":
      return { title: t("about.the_update_could_not_be"), why: t("about.the_disk_is_full_or"), manual: false };
    case "update.no_package":
      return { title: t("about.v_has_no_package_for", { v }), why: t("about.this_version_publishes_no_automatically"), manual: true };
    case "update.installer_failed":
      return { title: t("about.installing_v_did_not_start", { v }), why: t("about.the_system_or_security_software"), manual: true };
    case "update.not_applied":
      return {
        title: t("about.the_last_update_to_v", { v }),
        why: t("about.after_the_restart_current_is", { current }),
        manual: true,
      };
    case "update.install_rejected":
      return {
        title: t("about.switching_to_v_failed", { v }),
        why: t("about.the_running_version_was_not"),
        manual: true,
      };
    case "update.host_rejected":
    case "update.redirect_refused":
    case "update.too_large":
      return {
        title: t("about.downloading_v_was_interrupted", { v }),
        why: t("about.the_connection_dropped_or_timed"),
        manual: false,
      };
  }
  // A move that names no code cannot report what the write did to the install —
  // it may have half-applied — so it neither promises the old version is still
  // running nor hides the installer, which is the one path that works either way.
  if (p.code === undefined) {
    return { title: t("about.switching_to_v_failed", { v }), why: t("about.the_switch_stopped_without"), manual: true };
  }
  return { title: t("about.switching_to_v_failed", { v }), why: t("about.the_running_version_was_not"), manual: false };
}

// What the version page says when the catalog read itself failed. A read that
// answers nothing cannot tell a build whose channel address is gone from a
// passing outage, so this promises no retry and offers the path that works either way.
export function catalogFailureCopy(code: string | undefined, err: string): FailureCopy {
  if (code === "update.catalog_tls_untrusted") return untrustedCatalog();
  return {
    title: t("about.cannot_reach_the_version_index"),
    why: t("about.err_nothing_local_is_affected", { err }),
    manual: true,
  };
}

// Why this move downloads the whole package instead of only what changed,
// keyed by the code the kernel attached when it gave the delta up.
export function deltaSkippedCopy(code: string): string {
  switch (code) {
    case "update.delta.not_swappable":
      return t("about.the_install_folder_cannot_have");
    case "update.delta.fetch_failed":
      return t("about.the_changed_parts_could_not");
    case "update.delta.timed_out":
      return t("about.the_changed_parts_were_downloading");
    case "update.delta.mismatch":
      return t("about.the_changed_parts_failed_verification");
    case "update.delta.too_large":
      return t("about.this_jump_spans_many_versions");
    case "update.delta.disk":
      return t("about.the_changed_parts_could_not_2");
  }
  return t("about.updating_only_the_changed_parts");
}

// This repository only: the updater never points at the upstream project.
const REPO = "https://github.com/1012905/DeepSeek-Reasonix-rs";

// The release page carries every platform's full installer.
export function releasePage(v: string): string {
  return `${REPO}/releases/tag/studio-v${v.replace(/^v/, "")}`;
}

// A catalog that answered nothing names no version to link to, so the hand
// path lands on every release, newest first.
export function releasesPage(): string {
  return `${REPO}/releases`;
}
