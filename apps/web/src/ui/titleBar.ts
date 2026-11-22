// The window moves by its title bar, as a native app with a unified title bar
// does: a band across the top of the window that takes in the sidebar's top,
// the screen's header and the panel's header. A press there on anything but
// a control drags the window, and a double-click zooms it. One band replaces
// per-element drag regions, so every screen gets the same bar, including
// screens that draw no header of their own.
//
// The timing is Tauri's drag regions': macOS zooms on the second mouseup, and
// only if the pointer stayed put.

// Product decision: the band is the 6pt window margin and the 52pt screen
// header, so it ends where a header's rule line is drawn.
export const TITLE_BAR_HEIGHT = 58;

// Controls take their own presses, matched as Tauri's drag regions match them.
const CONTROL_TAGS = new Set(["A", "BUTTON", "INPUT", "SELECT", "TEXTAREA", "LABEL", "SUMMARY"]);
const CONTROL_ROLES = new Set(["button", "link", "menuitem", "tab", "checkbox", "radio", "switch", "option", "slider"]);
// A modal card, the floating New task or an open chooser covers the window; a
// press on its backdrop closes it instead.
const LAYERS = ["modal-layer", "float-layer", "popover-layer"];

function takesPress(element: Element): boolean {
  if (LAYERS.some((layer) => element.classList.contains(layer))) return true;
  const tabIndex = element.getAttribute("tabindex");
  const editable = element.getAttribute("contenteditable");
  return CONTROL_TAGS.has(element.tagName)
    || (editable !== null && editable !== "false")
    || (tabIndex !== null && tabIndex !== "-1")
    || CONTROL_ROLES.has(element.getAttribute("role") ?? "");
}

// Whether a press at this height, on this path from target to root, belongs
// to the title bar.
export function inTitleBar(y: number, path: readonly EventTarget[]): boolean {
  if (y >= TITLE_BAR_HEIGHT) return false;
  return !path.some((target) => "getAttribute" in target && takesPress(target as Element));
}

export function watchTitleBar(document: Document, drag: () => unknown, zoom: () => unknown): void {
  let zoomAt: { x: number; y: number } | null = null;
  document.addEventListener("mousedown", (event) => {
    if (event.button !== 0 || event.defaultPrevented || event.clientY >= TITLE_BAR_HEIGHT) return;
    if (!inTitleBar(event.clientY, event.composedPath())) return;
    if (event.detail === 2) {
      zoomAt = { x: event.clientX, y: event.clientY };
      return;
    }
    if (event.detail !== 1) return;
    // No text selection or focus change from a press that moves the window.
    event.preventDefault();
    void drag();
  });
  document.addEventListener("mouseup", (event) => {
    const at = zoomAt;
    zoomAt = null;
    if (event.button !== 0 || event.detail !== 2 || !at || event.clientX !== at.x || event.clientY !== at.y) return;
    void zoom();
  });
}
