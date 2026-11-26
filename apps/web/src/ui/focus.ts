import { useLayoutEffect } from "preact/hooks";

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
