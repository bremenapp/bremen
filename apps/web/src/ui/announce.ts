// VoiceOver hears a change only in a live region that was on the page before
// the change, so the page keeps two regions, unseen, made at start, for news
// that appears in a new element or changes in place: a sheet asking the user,
// a task on screen that finished or failed, or a new task's next step. The
// polite one waits for VoiceOver to finish speaking; the alert interrupts it,
// for a failure.
let polite: HTMLElement | null = null;
let urgent: HTMLElement | null = null;

export function watchAnnouncements(): void {
  polite = region("status");
  urgent = region("alert");
}

function region(role: "status" | "alert"): HTMLElement {
  const element = document.createElement("div");
  element.className = "announce";
  element.setAttribute("role", role);
  document.body.append(element);
  return element;
}

export function announce(text: string, interrupts = false): void {
  const shown = interrupts ? urgent : polite;
  if (!shown) return;
  // The same words again are a new announcement.
  shown.textContent = "";
  requestAnimationFrame(() => { shown.textContent = text; });
}
