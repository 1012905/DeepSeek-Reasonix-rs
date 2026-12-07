import { ref } from "vue";
import { reason } from "../i18n/kernel";

/**
 * The window-level error toast: a single errbar string plus the helpers that
 * write and clear it. Lifted out of App.vue so the shell only wires the
 * channel into the errbar and the toast stack.
 */
export function useToasts() {
  const error = ref("");

  /** Record an error through the toast channel, wording it through the kernel. */
  const fail = (e: unknown) => {
    error.value = reason(e);
  };

  const clearError = () => {
    error.value = "";
  };

  /** Write an already-worded message straight to the toast channel. */
  const setError = (message: string) => {
    error.value = message;
  };

  return { error, fail, clearError, setError };
}
