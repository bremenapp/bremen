// VoiceOver hears a change only in a live region that was on the page before
// the change, so the page keeps one polite region, unseen, made at start, for
// news that appears in a new element: a sheet asking the user, or a task on
// screen that finished or failed.
let region: HTMLElement | null = null;

export function watchAnnouncements(): void {
  region = document.createElement("div");
  region.className = "announce";
  region.setAttribute("role", "status");
  document.body.append(region);
}

export function announce(text: string): void {
  const shown = region;
  if (!shown) return;
  // The same words again are a new announcement.
  shown.textContent = "";
  requestAnimationFrame(() => { shown.textContent = text; });
}
