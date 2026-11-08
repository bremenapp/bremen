// Things that move from one place to another keep one identity across the
// window: a queued message becomes the user's reply in the thread when it is
// delivered. Both ends carry the same view-transition name, and the move
// animates only when the change runs through `fly`. Reduce Motion, or a
// WebKit without view transitions, changes the page at once.

import { hash } from "./viewed";

// The style both ends of a delivered message carry. CSS names are
// identifiers, so the text is hashed; the class picks the move's timing.
export function replyFlight(text: string): Record<string, string> {
  return { viewTransitionName: `reply-${hash(text)}`, viewTransitionClass: "reply" };
}

type Transitions = { startViewTransition?: (update: () => Promise<void>) => { ready: Promise<void> } };

// Runs `update`, which changes the page's state, as one animated move. The
// update runs once the old page is captured, and only if `current` still says
// it applies.
// Reduce Motion, or no way to tell, keeps the page still.
export function stillMotion(): boolean {
  return globalThis.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? true;
}

export function fly(update: () => void, current: () => boolean): void {
  const page = globalThis.document as (Document & Transitions) | undefined;
  if (!page?.startViewTransition || stillMotion()) {
    update();
    return;
  }
  const transition = page.startViewTransition(async () => {
    if (current()) update();
    // Preact draws in a microtask; the new page is captured after it.
    await Promise.resolve();
  });
  // A newer move, such as the other split pane's, skips this one. Its update
  // still runs; only the animation is dropped.
  transition.ready.catch(() => {});
}

// An approved Auto team's tiles fall into the task's who chip; the chip names
// the team only once they land. Without a fall the chip changes at once.
const landings = new Map<number, Promise<void>>();
export function landTeam(task: number, landed: Promise<void>): void {
  const settled = landed.catch(() => {}).finally(() => {
    if (landings.get(task) === settled) landings.delete(task);
  });
  landings.set(task, settled);
}
export function teamLanded(task: number): Promise<void> {
  return landings.get(task) ?? Promise.resolve();
}
