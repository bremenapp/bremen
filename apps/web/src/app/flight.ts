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

// Web Animations cannot read CSS variables. EASE is theme.css's --ease, and
// SPRING is the short overshoot other moves use in common.css.
export const EASE = "cubic-bezier(0.2, 0.8, 0.2, 1)";
export const SPRING = "cubic-bezier(0.34, 1.3, 0.64, 1)";
