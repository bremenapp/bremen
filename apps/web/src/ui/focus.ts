// The controls the keyboard reaches inside an element, in order: the modal's
// first stop and the thread's last drawn one.
const CONTROLS = "a[href], button:not(:disabled), input:not(:disabled), textarea:not(:disabled), select:not(:disabled), [tabindex]:not([tabindex='-1'])";

export function controlsIn(root: ParentNode, within = ""): HTMLElement[] {
  const selector = within ? `${within} :is(${CONTROLS})` : CONTROLS;
  return [...root.querySelectorAll<HTMLElement>(selector)].filter((element) => element.getClientRects().length > 0);
}
