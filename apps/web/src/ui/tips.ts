// Hints are Bremen's own tip: one ink line under the control after a short
// rest, gone on leaving or clicking. Any element with data-tip gets one, and
// a control that takes keyboard focus shows it at once. `tipped` also gives
// the text to VoiceOver as the element's description, and lets a line whose
// tip holds the only copy of a fact (why something failed) take focus.
// data-tip-side="left" or "right" puts it beside the control instead of under it.
// Text cut short with an ellipsis and no tip of its own shows itself whole,
// as macOS lists do.
let tip: HTMLDivElement | null = null;
let owner: Element | null = null;
let timer: ReturnType<typeof setTimeout> | null = null;

function hide(): void {
  if (timer) clearTimeout(timer);
  timer = null;
  owner = null;
  tip?.remove();
  tip = null;
}

function show(element: Element): void {
  const text = element.getAttribute("data-tip") ?? element.textContent;
  if (!text) return;
  tip?.remove();
  tip = document.createElement("div");
  tip.className = "tip";
  tip.textContent = text;
  document.body.append(tip);
  const anchor = element.getBoundingClientRect();
  const size = tip.getBoundingClientRect();
  const side = element.getAttribute("data-tip-side");
  let top: number;
  let left: number;
  if (side === "left" || side === "right") {
    // Controls stacked in a column ask for a side, so the tip leaves their
    // neighbours visible; it takes the other side when there is no room.
    const before = anchor.left - size.width - 8;
    const after = anchor.right + 8;
    const fitsAfter = after + size.width <= window.innerWidth - 4;
    left = side === "left" ? (before >= 4 || !fitsAfter ? before : after) : (fitsAfter || before < 4 ? after : before);
    top = anchor.top + anchor.height / 2 - size.height / 2;
  } else {
    top = anchor.bottom + 6;
    // Above the control when there is no room below it.
    if (top + size.height > window.innerHeight - 4) top = anchor.top - size.height - 6;
    left = anchor.left + anchor.width / 2 - size.width / 2;
  }
  left = Math.min(Math.max(left, 4), window.innerWidth - size.width - 4);
  top = Math.min(Math.max(top, 4), window.innerHeight - size.height - 4);
  tip.style.top = `${top}px`;
  tip.style.left = `${left}px`;
  owner = element;
}

export function tipped(text: string | null | undefined, focusable = false): Record<string, string | number | undefined> {
  if (!text) return {};
  return { "data-tip": text, "aria-description": text, tabIndex: focusable ? 0 : undefined };
}

// The text under the pointer, or one of its two nearest holders, when an
// ellipsis cuts it short.
function cut(target: Element | null): Element | null {
  for (let element = target, depth = 0; element && depth < 3; element = element.parentElement, depth += 1) {
    if (element.scrollWidth > element.clientWidth && getComputedStyle(element).textOverflow === "ellipsis") return element;
  }
  return null;
}

// WebKit sends no mouse events to a disabled control, and theme.css lets them
// fall through to what holds it, so the tip that says why it is off comes from
// the disabled control under the pointer inside that holder.
function disabledAt(target: Element | null, x: number, y: number): Element | null {
  if (!target?.querySelectorAll) return null;
  for (const element of target.querySelectorAll(":disabled[data-tip]")) {
    const box = element.getBoundingClientRect();
    if (x >= box.left && x <= box.right && y >= box.top && y <= box.bottom) return element;
  }
  return null;
}

export function watchTips(): void {
  document.addEventListener("mousemove", (event) => {
    const target = event.target as Element | null;
    const element = disabledAt(target, event.clientX, event.clientY);
    if (element === owner || (!element && !owner?.matches(":disabled"))) return;
    if (timer) clearTimeout(timer);
    if (!element) {
      hide();
      return;
    }
    owner = element;
    timer = setTimeout(() => show(element), tip ? 50 : 600);
  });
  document.addEventListener("mouseover", (event) => {
    const target = event.target as Element | null;
    const element = target?.closest?.("[data-tip]") ?? disabledAt(target, event.clientX, event.clientY) ?? cut(target);
    if (element === owner) return;
    if (timer) clearTimeout(timer);
    if (!element) {
      hide();
      return;
    }
    // A tip already showing moves at once, as the system's tooltips do.
    const delay = tip ? 50 : 600;
    timer = setTimeout(() => show(element), delay);
  });
  // Keyboard focus shows the tip at once; a click's focus does not.
  document.addEventListener("focusin", (event) => {
    const element = event.target as Element;
    if (!element.matches?.("[data-tip]:focus-visible")) return;
    if (timer) clearTimeout(timer);
    timer = null;
    show(element);
  });
  // A click, a key or a scroll puts the tip away, like the system's.
  for (const name of ["mousedown", "keydown", "wheel", "blur"]) window.addEventListener(name, hide, true);
}
