// The in-app browser as the page sees it: one per project folder, made and
// driven by the shell, which reports what it shows through the `browser`
// event. A task's column places it over a box of the page; the shell's web
// view lies over the page there. While one of the page's own layers (a tip,
// a menu, a popover, a sheet) overlaps that box, the box shows a picture of
// the browser and the web view hides, so the layer stays on top.
import type { BrowserState, ShellEvents } from "../native/host";
import type { AppModel } from "./model";
import { Store } from "./store";

export const browsers = new Store<{ readonly byLabel: Readonly<Record<string, BrowserState>> }>({ byLabel: {} });

export function browserEvent(model: AppModel, event: ShellEvents["browser"]): void {
  const byLabel = { ...browsers.state.byLabel };
  if ("closed" in event) {
    const closed = byLabel[event.label];
    if (!closed) return;
    delete byLabel[event.label];
    for (const pane of model.store.state.panes) {
      if (model.taskRow(pane.id)?.project === closed.project) pane.browserClosed();
    }
  } else byLabel[event.label] = event;
  browsers.set({ byLabel });
}

export function browserFor(project: string | undefined): BrowserState | null {
  if (!project) return null;
  return Object.values(browsers.state.byLabel).find((b) => b.project === project) ?? null;
}

// Product decision: the page is drawn 1200 points wide, the size roles see,
// and shrunk to fit the column. The shell keeps the same number.
export const DESKTOP_WIDTH = 1200;

// Layers that cover the whole window, backdrop and all: while one is open the
// browser hides, so a click on the backdrop over it still closes the layer.
const WINDOW_LAYERS = ".modal-layer, .float-layer, .popover-layer";
// Layers drawn at a place: the browser hides only when one overlaps it.
const PLACED_LAYERS = ".tip, .context-popover, .usage-popover, .mention-list, [role=menu]";

// The two panes share one observer. Once the last browser leaves, streaming
// messages and terminal output should no longer schedule layout checks.
const listeners = new Set<() => void>();
let observer: MutationObserver | undefined;
let frame: number | undefined;
export function watchLayers(place: () => void): () => void {
  listeners.add(place);
  if (!observer && typeof MutationObserver !== "undefined") {
    observer = new MutationObserver(() => {
      if (frame !== undefined) return;
      frame = requestAnimationFrame(() => {
        frame = undefined;
        for (const check of listeners) check();
      });
    });
    observer.observe(document.body, { childList: true, subtree: true });
  }
  return () => {
    listeners.delete(place);
    if (listeners.size) return;
    observer?.disconnect();
    observer = undefined;
    if (frame !== undefined) cancelAnimationFrame(frame);
    frame = undefined;
  };
}

export function overlapped(box: DOMRect): boolean {
  if (document.querySelector(WINDOW_LAYERS)) return true;
  for (const layer of document.querySelectorAll(PLACED_LAYERS)) {
    const r = layer.getBoundingClientRect();
    if (r.width > 0 && r.height > 0 && r.left < box.right && r.right > box.left && r.top < box.bottom && r.bottom > box.top) return true;
  }
  return false;
}
