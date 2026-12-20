import { draw, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { render } from "preact";
import { opened, pane, quiet, setup, taskView } from "./support/app";
import { waitFor } from "./support/shell";
import { find, FindBar, FindMatches } from "../src/screens/thread/FindBar";

test("using the selection with Find open reads each page and moves only once", async t => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("find"));
  const matches = new FindMatches();
  const moves: string[] = [];
  host.auto.thread_find = ({ after }) => ({
    matches: [{ id: after ? "b" : "a", ordinal: after ? 2 : 1, count: 0, markdown: ["**Re**view"] }],
    next: after ? null : "a",
  });
  const screen = await draw(<FindBar task={pane(model)} matches={matches} focused={() => true}
    reveal={hit => moves.push(hit.id)} repaint={() => {}} />);
  t.after(() => render(null, screen));
  await update(() => find("show"));
  await waitFor(() => document.activeElement?.tagName === "INPUT");
  t.mock.method(window.getSelection()!, "toString", () => "review");
  await update(() => find("selection"));
  await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
  await waitFor(() => matches.total === 2);
  assert.equal(host.sentCount("thread_find"), 2);
  assert.deepEqual(moves, ["b"]);
});
