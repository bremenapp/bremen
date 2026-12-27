import { draw, update, type as enterText } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { render } from "preact";
import { opened, pane, quiet, setup, taskView } from "./support/app";
import { waitFor } from "./support/shell";
import { find, FindBar, FindMatches } from "../src/screens/thread/FindBar";

async function openFind() {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("find"));
  const matches = new FindMatches();
  const moves: string[] = [];
  const screen = await draw(<FindBar task={pane(model)} matches={matches} focused={() => true}
    reveal={hit => moves.push(hit.id)} repaint={() => {}} />);
  await update(() => find("show"));
  await waitFor(() => document.activeElement?.tagName === "INPUT");
  return { host, matches, moves, screen, task: pane(model) };
}

test("a pending or failed search never navigates to matches of the previous query", async t => {
  const { host, matches, moves, screen } = await openFind();
  t.after(() => render(null, screen));
  const field = screen.querySelector("input");
  const status = () => screen.querySelector("[role=status]")?.textContent;
  await enterText(field, "first");
  await host.reply("thread_find", { matches: [{ id: "old", ordinal: 1, count: 1 }], next: null });
  await waitFor(() => status() === "1 of 1");
  await enterText(field, "second");
  assert.equal(status(), "Searching…");
  assert.equal(matches.current, null);
  await update(() => find("next"));
  await host.fail("thread_find", "read failed");
  await waitFor(() => status() === "Search failed");
  await update(() => find("previous"));
  assert.deepEqual(moves, ["old"]);
  await enterText(field, "third");
  await host.reply("thread_find", { matches: [], next: null });
  await waitFor(() => status() === "No results");
});

test("using the selection with Find open reads each page and moves only once", async t => {
  const { host, matches, moves, screen } = await openFind();
  t.after(() => render(null, screen));
  host.auto.thread_find = ({ after }) => ({
    matches: [{ id: after ? "b" : "a", ordinal: after ? 2 : 1, count: 0, markdown: ["**Re**view"] }],
    next: after ? null : "a",
  });
  t.mock.method(window.getSelection()!, "toString", () => "review");
  await update(() => find("selection"));
  await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
  await waitFor(() => matches.total === 2);
  assert.equal(host.sentCount("thread_find"), 2);
  assert.deepEqual(moves, ["b"]);
});

test("a refresh keeps the match selected while the reply was pending", async t => {
  const { host, matches, moves, screen, task } = await openFind();
  t.after(() => render(null, screen));
  await enterText(screen.querySelector("input"), "test");
  const result = { matches: [{ id: "a", ordinal: 1, count: 3 }], next: null };
  await host.reply("thread_find", result);
  await waitFor(() => matches.total === 3);
  await update(() => {
    task.thread.headRevision++;
    task.store.set({ threadVersion: task.store.state.threadVersion + 1 });
  });
  await waitFor(() => host.count("thread_find") === 1);
  await update(() => find("previous"));
  await update(async () => { await host.reply("thread_find", result); });
  assert.equal(matches.current?.nth, 1);
  assert.deepEqual(moves, ["a", "a"]);
});

test("refocusing Find keeps the chosen result without repeating the search", async t => {
  const { host, matches, moves, screen } = await openFind();
  t.after(() => render(null, screen));
  const field = screen.querySelector("input")!;
  await enterText(field, "word");
  await host.reply("thread_find", { matches: [{ id: "a", ordinal: 1, count: 3 }], next: null });
  await waitFor(() => matches.total === 3);
  await update(() => find("previous"));
  field.blur();
  await update(() => find("show"));
  await waitFor(() => document.activeElement === field);
  assert.equal(host.sentCount("thread_find"), 1);
  assert.equal(matches.current?.nth, 1);
  assert.equal(moves.length, 2);
});
