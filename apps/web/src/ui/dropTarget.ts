// The message box that files dropped at a point attach to: the box under the
// point, or else the screen's only box. Dropping and the drag highlight both
// ask here, so the marked box is the one that receives the files.
export function dropTarget(x: number, y: number): HTMLElement | null {
  const under = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-attach]");
  if (under) return under;
  const boxes = document.querySelectorAll<HTMLElement>("[data-attach]");
  return boxes.length === 1 ? boxes[0]! : null;
}

let marked: HTMLElement | null = null;
// Marks the box files would drop into, or clears the mark. Drags report every
// mouse move, so the page changes only when the box does.
export function markDropTarget(box: HTMLElement | null): void {
  if (box === marked) return;
  if (marked) delete marked.dataset.dropping;
  if (box) box.dataset.dropping = "";
  marked = box;
}
