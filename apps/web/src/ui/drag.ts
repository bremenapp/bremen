// Empty title bar areas move the window, as the native title bar does. The
// page marks them with .drag-region; buttons and fields inside stay clickable.
// The shell hit-tests mouse downs against the rectangles sent here.
import { shell } from "../native/host";

const interactive = "button, input, textarea, select, a, [contenteditable], [role=button], .no-drag";
let last = "";
let scheduled = false;

function rect(element: Element): number[] {
  const r = element.getBoundingClientRect();
  return [r.x, r.y, r.width, r.height];
}

export function updateDragRegions(): void {
  if (scheduled) return;
  scheduled = true;
  requestAnimationFrame(() => {
    scheduled = false;
    const regions = [...document.querySelectorAll(".drag-region")];
    const exclusions = regions.flatMap((region) => [...region.querySelectorAll(interactive)]);
    const message = { kind: "dragRegions" as const, regions: regions.map(rect), exclusions: exclusions.map(rect) };
    const text = JSON.stringify(message);
    if (text === last) return;
    last = text;
    void shell(message);
  });
}

export function watchDragRegions(): void {
  window.addEventListener("resize", updateDragRegions);
  new MutationObserver(updateDragRegions).observe(document.body, { childList: true, subtree: true });
  updateDragRegions();
}
