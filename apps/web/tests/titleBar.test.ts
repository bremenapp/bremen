import assert from "node:assert/strict";
import { test } from "node:test";
import { inTitleBar, TITLE_BAR_HEIGHT, watchTitleBar } from "../src/ui/titleBar";

// An element stand-in with what the title bar reads.
function element(tagName: string, attributes: Record<string, string> = {}, classes: string[] = []) {
  return { tagName, getAttribute: (name: string) => attributes[name] ?? null, classList: { contains: (c: string) => classes.includes(c) } };
}
const header = element("HEADER");
const title = element("SPAN");
const root = [element("MAIN"), element("DIV", {}, ["window"]), element("BODY"), element("HTML")];

test("a press in the top band drags unless it lands on a control or a layer", () => {
  assert.equal(inTitleBar(20, [title, header, ...root] as never), true);
  assert.equal(inTitleBar(TITLE_BAR_HEIGHT - 1, [header, ...root] as never), true);
  assert.equal(inTitleBar(TITLE_BAR_HEIGHT, [header, ...root] as never), false);
  assert.equal(inTitleBar(20, [element("SPAN"), element("BUTTON"), header, ...root] as never), false);
  assert.equal(inTitleBar(20, [element("DIV", { role: "tab" }), ...root] as never), false);
  assert.equal(inTitleBar(20, [element("DIV", { tabindex: "0" }), ...root] as never), false);
  assert.equal(inTitleBar(20, [element("DIV", { tabindex: "-1" }), ...root] as never), true);
  assert.equal(inTitleBar(20, [element("DIV", {}, ["modal-backdrop"]), element("DIV", {}, ["modal-layer"]), ...root] as never), false);
});

test("one press drags; a double-click zooms on its mouseup if the pointer stayed put", () => {
  const page = new EventTarget();
  const calls: string[] = [];
  watchTitleBar(page as never, () => calls.push("drag"), () => calls.push("zoom"));
  const mouse = (type: string, detail: number, x = 100, y = 20) => {
    const event = new Event(type, { cancelable: true });
    Object.assign(event, { button: 0, detail, clientX: x, clientY: y, composedPath: () => [title, header, ...root] });
    page.dispatchEvent(event);
    return event;
  };
  assert.equal(mouse("mousedown", 1).defaultPrevented, true);
  mouse("mouseup", 1);
  mouse("mousedown", 2);
  mouse("mouseup", 2);
  assert.deepEqual(calls, ["drag", "zoom"]);
  mouse("mousedown", 2);
  mouse("mouseup", 2, 104);
  mouse("mousedown", 1, 100, 200);
  assert.deepEqual(calls, ["drag", "zoom"]);
});
