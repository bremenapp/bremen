// Dragging a sidebar task row onto the left or right half of the task panes.
// The drag is pointer events inside the page, so the shell's file drag and
// drop never sees it, and its marks never show for files.
//
// Product decision: a press becomes a drag after 4pt of travel, as AppKit's
// drag threshold, so a click still opens the task.
const THRESHOLD = 4;

export type Side = 0 | 1;

// The half of the panes under the pointer: 0 for left, 1 for right; null
// outside the panes.
export function dropSide(panes: { left: number; top: number; width: number; height: number }, x: number, y: number): Side | null {
  if (x < panes.left || x > panes.left + panes.width || y < panes.top || y > panes.top + panes.height) return null;
  return x < panes.left + panes.width / 2 ? 0 : 1;
}

let dragged = false;
// A drag that just ended swallows the click its release sends to the row.
export function endedDrag(): boolean {
  const was = dragged;
  dragged = false;
  return was;
}

// Follows a press on `row`. Past the threshold a ghost of the row lifts from
// where it was pressed and follows the pointer; the half it is over is marked.
// Release on a half drops the task there; anywhere else, or Escape, sends the
// ghost back to its row.
export function followRowDrag(event: PointerEvent, row: HTMLElement, title: string, drop: (side: Side) => void): void {
  if (event.button !== 0 || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey) return;
  const start = { x: event.clientX, y: event.clientY };
  // Moves and the release reach the page even outside the window.
  row.setPointerCapture?.(event.pointerId);
  const origin = row.getBoundingClientRect();
  let ghost: HTMLElement | null = null;
  let side: Side | null = null;
  const panes = () => document.querySelector<HTMLElement>(".task-panes");
  const mark = (next: Side | null) => {
    if (next === side) return;
    side = next;
    const element = panes();
    if (!element) return;
    if (next === null) delete element.dataset.rowDrop;
    else element.dataset.rowDrop = next === 0 ? "left" : "right";
  };
  const move = (moved: PointerEvent) => {
    const dx = moved.clientX - start.x;
    const dy = moved.clientY - start.y;
    if (!ghost) {
      if (Math.hypot(dx, dy) < THRESHOLD) return;
      ghost = document.createElement("div");
      ghost.className = "row-ghost";
      ghost.textContent = title;
      Object.assign(ghost.style, { left: `${origin.left}px`, top: `${origin.top}px`, width: `${origin.width}px` });
      document.body.append(ghost);
      dragged = true;
    }
    ghost.style.transform = `translate(${dx}px, ${dy}px)`;
    const element = panes();
    mark(element ? dropSide(element.getBoundingClientRect(), moved.clientX, moved.clientY) : null);
  };
  const finish = (dropped: boolean) => {
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", up);
    window.removeEventListener("keydown", escape, true);
    const target = dropped ? side : null;
    mark(null);
    if (!ghost) return;
    const leaving = ghost;
    // The ghost settles where it went: into its half, or back onto its row.
    leaving.classList.add(target === null ? "returning" : "dropping");
    if (target === null) leaving.style.transform = "";
    leaving.addEventListener("transitionend", () => leaving.remove(), { once: true });
    setTimeout(() => leaving.remove(), 400);
    if (target !== null) drop(target);
  };
  const up = () => finish(true);
  const escape = (key: KeyboardEvent) => {
    if (key.key !== "Escape") return;
    key.preventDefault();
    finish(false);
  };
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", up);
  window.addEventListener("keydown", escape, true);
}
