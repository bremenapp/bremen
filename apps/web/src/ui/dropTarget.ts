import { sheetAnswer } from "./focus";

// Where dragged files can drop: the center panel of the task, Chat and new
// task screens, each marked data-drop-zone. Files dropped anywhere in it attach
// to its message box; the sidebar, the right panel and pages without a box
// take none. Dropping and the drag highlight both ask here, so what is marked
// is what receives the files.
export function dropTarget(x: number, y: number): HTMLElement | null {
  return document.elementFromPoint(x, y)?.closest("[data-drop-zone]")?.querySelector<HTMLElement>("[data-attach]") ?? null;
}

// ⌘L: the shown screen's message box takes the keyboard; in split view, the
// focused pane's. While a request's sheet stands in for the box, its first
// answer does (`sheetAnswer`).
export function focusMessageBox(pane: number): void {
  const root = document.querySelector<HTMLElement>(`[data-pane="${pane}"]`);
  const target = root
    ? root.querySelector<HTMLElement>("[data-attach] textarea") ?? sheetAnswer(root)
    : document.querySelector<HTMLElement>("[data-attach] textarea");
  target?.focus();
}

let marked: HTMLElement | null = null;
// Marks the box files would drop into and its panel, or clears both. Drags
// report every mouse move, so the page changes only when the box does.
export function markDropTarget(box: HTMLElement | null): void {
  if (box === marked) return;
  for (const element of [marked, marked?.closest<HTMLElement>("[data-drop-zone]")]) delete element?.dataset.dropping;
  for (const element of [box, box?.closest<HTMLElement>("[data-drop-zone]")]) if (element) element.dataset.dropping = "";
  marked = box;
}
