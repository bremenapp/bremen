// Hints are Bremen's own tip: one ink line under the control after a short
// rest, gone on leaving or clicking. Any element with data-tip gets one; the
// text is its accessible description too.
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
  const text = element.getAttribute("data-tip");
  if (!text) return;
  tip?.remove();
  tip = document.createElement("div");
  tip.className = "tip";
  tip.textContent = text;
  document.body.append(tip);
  const anchor = element.getBoundingClientRect();
  const size = tip.getBoundingClientRect();
  let top = anchor.bottom + 6;
  // Above the control when there is no room below it.
  if (top + size.height > window.innerHeight - 4) top = anchor.top - size.height - 6;
  let left = Math.min(Math.max(anchor.left + anchor.width / 2 - size.width / 2, 4), window.innerWidth - size.width - 4);
  // A control on the window's right edge, like the outline, tips to its left.
  if (element.getAttribute("data-tip-side") === "left") {
    top = anchor.top + anchor.height / 2 - size.height / 2;
    left = Math.max(anchor.left - size.width - 8, 4);
  }
  tip.style.top = `${top}px`;
  tip.style.left = `${left}px`;
  owner = element;
}

export function watchTips(): void {
  document.addEventListener("mouseover", (event) => {
    const element = (event.target as Element | null)?.closest?.("[data-tip]") ?? null;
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
  // A click, a key or a scroll puts the tip away, like the system's.
  for (const name of ["mousedown", "keydown", "wheel", "blur"]) window.addEventListener(name, hide, true);
}
