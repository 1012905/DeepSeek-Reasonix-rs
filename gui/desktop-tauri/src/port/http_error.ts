// The status is the part callers branch on: a 409 from /resume means a turn
// owns that session, which is a question to put to the user rather than a
// failure.

export class HttpError extends Error {
  // The kernel's machine-readable refusal, when it sent one. Callers show it
  // through i18n/kernel.say() rather than printing message: the message is
  // English fallback for logs, not what a reader should see.
  readonly reason?: { code?: string; error?: string; params?: Record<string, string | number> };

  // Whether the answer carried anything a reader can use. A dead process or a
  // proxy answers with neither a code nor a body, and then message is only a
  // path and a number — true of the failure, useless to the person seeing it.
  readonly detailed: boolean;

  constructor(
    readonly status: number,
    message: string,
    reason?: { code?: string; error?: string; params?: Record<string, string | number> },
    detailed = true,
  ) {
    super(message);
    this.reason = reason;
    this.detailed = detailed;
  }
}

export type DeliveryFault = "kernel_busy" | "unreachable" | "ui_stalled";

// Whether a failure means the kernel never mounted this route at all, rather
// than that a route it does have answered badly.
//
// The Rust router has no coded fallback: an unmounted path is answered by a
// plain 404 (or 501 where a method is refused) with no machine-readable code,
// while a mounted route that refuses always carries one — even its own
// `request.not_found`, which names the thing that was not found. So the absent
// code is the whole signal, and a caller may treat the answer as a version
// fact about the kernel rather than a fault to report.
//
// Anything carrying a code stays a failure: a kernel that has the route and
// refused must never be made to look like one that does not.
export const noRoute = (e: unknown): boolean =>
  e instanceof HttpError && (e.status === 404 || e.status === 501) && !e.reason?.code;

// A device this kernel will not let in with what it holds. Only a fresh pairing
// changes that answer, so it is the one refusal a page can act on itself; the
// wording of it belongs to i18n/kernel, which maps the same code.
export const DEVICE_UNPAIRED = "device.unauthorized";

// Whether a failure is the refusal of a pairing, not of the way here: the page
// can offer a new code, and nothing else. Routed on the code the kernel sent,
// never on its sentence.
export const needsPairing = (e: unknown): boolean =>
  e instanceof HttpError && e.status === 401 && e.reason?.code === DEVICE_UNPAIRED;

// A call the kernel never answered within its bounded wait. The request may or
// may not have landed, so the identity is the fault: the kernel was slow, could
// not be reached, or this window's own event loop was too starved to say which.
export class DeliveryError extends Error {
  constructor(readonly fault: DeliveryFault, readonly path?: string) {
    super("request unconfirmed: " + fault + (path ? " " + path : ""));
    this.name = "DeliveryError";
  }
}
