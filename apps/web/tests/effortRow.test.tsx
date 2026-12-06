// The Effort row under a model chip's list is a radio group: ←→ move the
// choice a step, Home and End go to the ends, and only the chosen level takes Tab.
import { all, draw, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { EffortRow } from "../src/ui/RoleSettings";

const press = (target: Element, key: string) =>
  update(() => { target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })); });

test("arrow keys, Home and End choose the next level and move focus with it", async () => {
  const picked: string[] = [];
  const screen = await draw(<EffortRow levels={["low", "medium", "high", "max"]} value="medium" choose={(v) => picked.push(v)} />);
  const levels = () => all(screen, "[role=radio]");
  assert.deepEqual(levels().map((b) => b.tabIndex), [-1, 0, -1, -1]);
  await press(levels()[1]!, "ArrowRight");
  await press(levels()[2]!, "End");
  await press(levels()[3]!, "ArrowRight");
  await press(levels()[3]!, "Home");
  await press(levels()[0]!, "ArrowLeft");
  assert.deepEqual(picked, ["high", "max", "low"]);
  assert.equal(document.activeElement, levels()[0]);
  assert.deepEqual(levels().map((b) => b.getAttribute("aria-checked")), ["true", "false", "false", "false"]);
});
