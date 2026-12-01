// The in-app browser as the page sees it: one per project folder, made and
// driven by the shell, which reports what it shows through the `browser`
// event. A task's column places it over a box of the page; the shell's web
// view lies over the page there. While one of the page's own layers (a tip,
// a menu, a popover, a sheet) overlaps that box, the box shows a picture of
// the browser and the web view hides, so the layer stays on top.
import { Store } from "./store";

export interface BrowserActing {
  readonly role: string;
  readonly task: number;
  readonly doing: string;
}
export interface BrowserState {
  readonly label: string;
  readonly project: string;
  readonly url: string;
  readonly title: string;
  // The role acting now, from any task of the project.
  readonly acting: BrowserActing | null;
  // A passing line, such as a finished download.
  readonly notice: string;
  // The user stopped roles in the browser.
  readonly paused: boolean;
  // The user is pointing at something to note.
  readonly picking: boolean;
  // In a window of its own instead of a task's column.
  readonly detached: boolean;
}

export const browsers = new Store<{ readonly byLabel: Readonly<Record<string, BrowserState>> }>({ byLabel: {} });

export function browserEvent(event: BrowserState | { label: string; closed: true }): void {
  const byLabel = { ...browsers.state.byLabel };
  if ("closed" in event) delete byLabel[event.label];
  else byLabel[event.label] = event;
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

// Bumped whenever the page's layers may have changed; boxes check again.
export const layers = new Store<{ readonly version: number }>({ version: 0 });
let watching = false;
export function watchLayers(): void {
  if (watching || typeof MutationObserver === "undefined") return;
  watching = true;
  let queued = false;
  new MutationObserver(() => {
    if (queued) return;
    queued = true;
    requestAnimationFrame(() => {
      queued = false;
      layers.set({ version: layers.state.version + 1 });
    });
  }).observe(document.body, { childList: true, subtree: true });
}

export function overlapped(box: DOMRect): boolean {
  if (document.querySelector(WINDOW_LAYERS)) return true;
  for (const layer of document.querySelectorAll(PLACED_LAYERS)) {
    const r = layer.getBoundingClientRect();
    if (r.width > 0 && r.height > 0 && r.left < box.right && r.right > box.left && r.top < box.bottom && r.bottom > box.top) return true;
  }
  return false;
}
