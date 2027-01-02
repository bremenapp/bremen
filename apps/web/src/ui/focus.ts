import { useLayoutEffect } from "preact/hooks";
import { composingKey } from "./sendsOnReturn";

// The controls the keyboard reaches inside an element, in order: the modal's
// first stop and the thread's last drawn one.
const CONTROLS = "a[href], button:not(:disabled), input:not(:disabled), textarea:not(:disabled), select:not(:disabled), [tabindex]:not([tabindex='-1'])";

// While a layer over the window shows, the window under it is inert, so Tab
// and VoiceOver stay in the layer; after, the keyboard goes back to the opener.
export function useLayerFocus(layer: { current: HTMLElement | null }, shown: boolean, opener: () => HTMLElement | null): void {
  useLayoutEffect(() => {
    const host = layer.current;
    if (!shown || !host) return;
    const back = opener();
    // Only what this layer made inert is woken after, so a dialog over the
    // floating New task leaves the window under both inert when it closes.
    const under = [...(host.parentElement?.children ?? [])]
      .filter((e): e is HTMLElement => e !== host && e instanceof HTMLElement && !e.inert);
    for (const element of under) element.inert = true;
    return () => {
      for (const element of under) element.inert = false;
      if (back?.isConnected) back.focus();
    };
  }, [shown]);
}

// An input, a text area or editable text, which keeps keys such as Escape and ⌘A.
export function editable(element: Element | null): boolean {
  return element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement
    || (element instanceof HTMLElement && element.isContentEditable);
}

// A radio group is one Tab stop: the chosen radio, else the first. Reaching
// it chooses nothing.
export function radioStop(chosen: number, count: number): number {
  return chosen >= 0 && chosen < count ? chosen : 0;
}
// The radio a key moves to from the Tab stop `at`: the arrows go one step,
// Home and End to the ends. A list of choices goes round the ends (`wrap`);
// an ordered scale stops at them. Null for any other key.
export function radioKey(key: string, at: number, count: number, wrap: boolean): number | null {
  if (count === 0) return null;
  if (key === "Home") return 0;
  if (key === "End") return count - 1;
  const step = key === "ArrowDown" || key === "ArrowRight" ? 1 : key === "ArrowUp" || key === "ArrowLeft" ? -1 : 0;
  if (step === 0) return null;
  return wrap ? (at + step + count) % count : Math.min(count - 1, Math.max(0, at + step));
}

export function moveRadio(event: KeyboardEvent): void {
  const target = event.target as HTMLElement | null;
  const group = target?.closest<HTMLElement>('[role="radiogroup"]');
  if (event.defaultPrevented || composingKey(event) || !group || !target?.matches('[role="radio"]') || event.metaKey || event.ctrlKey || event.altKey) return;
  const all = [...group.querySelectorAll<HTMLElement>('[role="radio"]')];
  const next = radioKey(event.key, all.indexOf(target), all.length, true);
  if (next === null) return;
  event.preventDefault();
  // The radio's own press chooses, as a click would.
  all[next]?.click();
  all[next]?.focus();
}

export function controlsIn(root: ParentNode, within = ""): HTMLElement[] {
  const selector = within ? `${within} :is(${CONTROLS})` : CONTROLS;
  return [...root.querySelectorAll<HTMLElement>(selector)].filter((element) => element.getClientRects().length > 0);
}

// A request sheet's first answer: the main approval button, a choice or the
// answer field, else any control but its header and copy marks.
export function sheetAnswer(root: ParentNode): HTMLElement | undefined {
  const controls = controlsIn(root, ".wait-sheet");
  return controls.find((control) => control.matches(".approval-main, .choice-row, textarea, input"))
    ?? controls.find((control) => !control.matches(".wait-head, .copy-button"));
}
