// What is installed, what could be, and how far a download has got.
export interface VersionEntry {
  version: string;
  tag: string;
  publishedAt: string;
  hasNotes: boolean;
  current: boolean;
  older: boolean;
}

// One release's notes. cached says only where they came from.
export interface VersionNotes {
  version: string;
  markdown: string;
  cached: boolean;
}

// The running version was pulled after publication; reason is the publisher's.
export interface WithdrawnNote {
  version: string;
  reason: string;
}

// err rides alongside the data: an unreachable catalog must not hide which
// version is running. errCode is why the read failed, as a dotted code: a trust
// failure and a refused socket need different advice, and the sentence alone
// cannot tell them apart.
// What this machine does about new releases on its own. Neither mode installs
// anything: notify only reads the catalog and says when a release is newer.
export type UpdateMode = "manual" | "notify" | "download";

export interface VersionHub {
  current: string;
  pinned: string;
  stalePin: boolean;
  latest: string;
  newer: boolean;
  versions: VersionEntry[];
  withdrawn?: WithdrawnNote;
  err?: string;
  errCode?: string;
}

// One report from an install in flight. received/total are meaningful only
// while downloading; verifying is the pause after the last byte, which is long
// enough on a large artifact that not naming it reads as a hang. ready is a
// verified release waiting for the user to allow the restart, applying the
// moment after they did. authorizing is the Linux package prompt, and idle is
// what a kernel that has installed nothing this launch answers rather than an
// empty body. cancelled is a download the person stopped: not a failure, and
// another move may start at once. code says why an error happened, as a dotted
// code.
export interface UpdateProgress {
  version: string;
  phase: "idle" | "downloading" | "verifying" | "downloaded" | "ready" | "applying" | "authorizing" | "relaunching" | "error" | "cancelled";
  received: number;
  total: number;
  err?: string;
  code?: string;
  stalls?: number;
  delta_skipped?: string;
}

// Where this install keeps its logs, and the crash files the kernel left there.
// at is when the file was last written, as an RFC 3339 instant.
export interface StudioLogs {
  dir: string;
  crashDir: string;
  crashes: StudioCrash[];
  // More crash files exist than are listed.
  truncated: boolean;
}

export interface StudioCrash {
  name: string;
  at: string;
  bytes: number;
}
