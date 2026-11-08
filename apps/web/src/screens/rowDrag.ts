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

// Follows a press on `row`. Past the threshold a ghost of the row lifts from
// where it was pressed and follows the pointer; the half it is over is marked.
// Release on a half drops the task there; anywhere else, Escape or a cancelled
// pointer sends the ghost back to its row. A drag never also clicks the row.
export function followRowDrag(event: PointerEvent, row: HTMLElement, title: string, drop: (side: Side) => void): void {
  if (event.button !== 0 || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey) return;
  const start = { x: event.clientX, y: event.clientY };
  // Moves and the release reach the page even outside the window.
  row.setPointerCapture?.(event.pointerId);
  // Set once the drag starts; the panes do not move while a row is dragged.
  let drag: { ghost: HTMLElement; panes: HTMLElement | null; bounds: DOMRect | null } | null = null;
  let side: Side | null = null;
  const mark = (next: Side | null) => {
    if (next === side || !drag?.panes) return;
    side = next;
    if (next === null) delete drag.panes.dataset.rowDrop;
    else drag.panes.dataset.rowDrop = next === 0 ? "left" : "right";
  };
  const move = (moved: PointerEvent) => {
    const dx = moved.clientX - start.x;
    const dy = moved.clientY - start.y;
    if (!drag) {
      if (Math.hypot(dx, dy) < THRESHOLD) return;
      const origin = row.getBoundingClientRect();
      const ghost = document.createElement("div");
      ghost.className = "row-ghost";
      ghost.textContent = title;
      Object.assign(ghost.style, { left: `${origin.left}px`, top: `${origin.top}px`, width: `${origin.width}px` });
      document.body.append(ghost);
      const panes = document.querySelector<HTMLElement>(".task-panes");
      drag = { ghost, panes, bounds: panes?.getBoundingClientRect() ?? null };
    }
    drag.ghost.style.transform = `translate(${dx}px, ${dy}px)`;
    mark(drag.bounds ? dropSide(drag.bounds, moved.clientX, moved.clientY) : null);
  };
  const finish = (dropped: boolean) => {
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", up);
    window.removeEventListener("pointercancel", cancel);
    window.removeEventListener("keydown", escape, true);
    const target = dropped ? side : null;
    mark(null);
    if (!drag) return;
    // The release's click belongs to the drag, not to the row under it.
    const swallow = (click: MouseEvent) => click.stopPropagation();
    window.addEventListener("click", swallow, { capture: true, once: true });
    setTimeout(() => window.removeEventListener("click", swallow, { capture: true }));
    const { ghost } = drag;
    // The ghost settles where it went: into its half, or back onto its row.
    ghost.classList.add(target === null ? "returning" : "dropping");
    if (target === null) ghost.style.transform = "";
    // Reduce Motion leaves no transition to end, so a timer removes it too.
    ghost.addEventListener("transitionend", () => ghost.remove(), { once: true });
    setTimeout(() => ghost.remove(), 400);
    if (target !== null) drop(target);
  };
  const up = () => finish(true);
  const cancel = () => finish(false);
  const escape = (key: KeyboardEvent) => {
    if (key.key !== "Escape") return;
    key.preventDefault();
    finish(false);
  };
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", up);
  window.addEventListener("pointercancel", cancel);
  window.addEventListener("keydown", escape, true);
}
