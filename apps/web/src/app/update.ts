// Settings › Version: what the shell's update state (apps/shell/src/updates.rs)
// reads as, and the one action it offers.
import type { UpdateStatus } from "../native/host";

export interface UpdateLine {
  readonly text: string;
  readonly busy: boolean;
  // check asks the release endpoint again; install is the user's yes to download,
  // install and restart once no task runs.
  readonly action: { readonly kind: "check" | "install"; readonly label: string } | null;
}

const checkAgain = { kind: "check", label: "Check for Updates" } as const;

export function updateLine(status: UpdateStatus): UpdateLine {
  switch (status.state) {
    case "off": return { text: "Updates are off in debug builds", busy: false, action: null };
    case "notChecked": return { text: "", busy: false, action: checkAgain };
    case "checking": return { text: "Checking", busy: true, action: null };
    case "current": return { text: "Up to date", busy: false, action: checkAgain };
    // Offline, or no release published yet: a quiet line, not an error.
    case "checkFailed": return { text: "Couldn't check for updates", busy: false, action: checkAgain };
    case "available": return { text: `${status.version} is available`, busy: false, action: { kind: "install", label: "Update and Restart" } };
    case "downloading": return { text: `Downloading ${status.version}`, busy: true, action: null };
    case "ready": return { text: `Restarts with ${status.version} when running tasks finish`, busy: false, action: null };
    case "installFailed": return { text: `Couldn't install ${status.version}`, busy: false, action: { kind: "install", label: "Try Again" } };
  }
}
