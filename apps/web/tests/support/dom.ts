// Screen tests: a happy-dom window stands in for the web view, so a test draws
// the real components and reads what the user would see. Install it before
// importing screen code, since some modules read `window` or `document` when
// they load. Each test file runs in its own process, so the globals stay there.
import { Window } from "happy-dom";
import { render, type ComponentChild } from "preact";
import { act } from "preact/test-utils";

const window = new Window({ width: 1280, height: 800, url: "http://localhost/" });
// Everything the window has that Node lacks becomes a global, as in the page,
// where `innerHeight` and `document` need no `window.` before them.
const globals = globalThis as unknown as Record<string, unknown>;
const names = new Set<string>();
for (let o: object | null = window; o && o !== Object.prototype; o = Object.getPrototypeOf(o)) {
  for (const name of Object.getOwnPropertyNames(o)) names.add(name);
}
for (const name of names) {
  if (name in globals && name !== "window") continue;
  const value = (window as unknown as Record<string, unknown>)[name];
  if (value === undefined) continue;
  Object.defineProperty(globals, name, {
    configurable: true, writable: true,
    value: typeof value === "function" && !/^[A-Z]/.test(name) ? value.bind(window) : value,
  });
}

// Draws `node` into a fresh root and waits for its effects.
export async function draw(node: ComponentChild): Promise<HTMLElement> {
  const root = document.createElement("div");
  document.body.replaceChildren(root);
  await act(() => render(node, root));
  return root;
}

// Lets state changes made outside a user action reach the screen.
export async function update(change: () => void | Promise<void>): Promise<void> {
  await act(change);
}

export async function click(element: Element | null | undefined): Promise<void> {
  if (!element) throw new Error("Nothing to click");
  await act(() => { (element as HTMLElement).click(); });
}

// Types into a field as the user would: the value changes, then an input event.
export async function type(field: Element | null | undefined, text: string): Promise<void> {
  if (!(field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement)) throw new Error("No field to type in");
  await act(() => {
    field.value = text;
    // Node has its own Event, which the window does not take.
    field.dispatchEvent(new window.Event("input", { bubbles: true }) as unknown as Event);
  });
}

// What the user reads in `element`, with runs of space made one.
export function text(element: Element | null | undefined): string {
  return (element?.textContent ?? "").replace(/\s+/g, " ").trim();
}

// Every element matching `selector` under `root`.
export function all(root: ParentNode, selector: string): HTMLElement[] {
  return [...root.querySelectorAll<HTMLElement>(selector)];
}

// happy-dom lays nothing out, so every box is empty and a thread that draws
// only the rows near its view never settles. This gives a rough layout
// instead: each element one 20pt line below the one before it in the page,
// and every element as tall as a window tall enough for the whole thread.
// Call it before drawing a thread.
export function roughLayout(): void {
  const line = 20;
  Object.defineProperty(globals, "innerHeight", { configurable: true, writable: true, value: 100_000 });
  const element = window.HTMLElement.prototype as unknown as HTMLElement;
  Object.defineProperty(element, "getBoundingClientRect", {
    configurable: true,
    value(this: HTMLElement) {
      const top = [...document.querySelectorAll("*")].indexOf(this) * line;
      return new DOMRect(0, top, 600, line);
    },
  });
  Object.defineProperty(element, "clientHeight", { configurable: true, get: () => innerHeight });
}
