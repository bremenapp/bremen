import { draw, text, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { render } from "preact";
import { opened, pane, quiet, setup, shell, taskView } from "./support/app";
import { home, sleep, task, waitFor } from "./support/shell";
import { browserEvent, watchLayers } from "../src/app/browser";
import { BrowserColumn } from "../src/screens/panel/Browser";
import { useStore } from "../src/app/store";
import type { TaskView } from "../src/app/taskView";

const browser = {
  label: "demo", project: "/projects/demo", url: "about:blank", title: "",
  acting: null, notice: "", paused: false, picking: false, detached: false,
};

function Column({ view }: { view: TaskView }) {
  return useStore(view.panel, s => s.browser) ? <BrowserColumn view={view} /> : <p>Panel</p>;
}

test("one shared browser follows focus and panel changes, then closes in both panes", async t => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(1), task(2)] }));
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  const left = pane(model);
  model.openInSplit(2);
  await host.reply("open_task", taskView("two"));
  const right = pane(model);
  model.nameBrowserRecipient({ label: browser.label, task: 1 });
  assert.deepEqual(shell.calls.find(c => c.cmd === "browser_note_title")?.args,
    { label: browser.label, task: 1, title: "Task 1" });
  left.panel.set({ open: true, tab: "changes", browser: true });
  right.panel.set({ browser: true });
  browserEvent(model, browser);
  const root = await draw(<><section><Column view={left} /></section><section><Column view={right} /></section></>);
  t.after(() => render(null, root));
  const owner = () => [...root.children].map(el => !!el.querySelector(".browser-page"));
  assert.deepEqual(owner(), [false, true]);
  await update(() => right.panel.set({ browser: false }));
  assert.deepEqual(owner(), [true, false]);
  await update(() => right.panel.set({ browser: true }));
  assert.deepEqual(owner(), [false, true]);
  await update(() => model.focusPane(0));
  assert.deepEqual(owner(), [true, false]);
  await update(() => browserEvent(model, { ...browser, detached: true }));
  assert.deepEqual(owner(), [false, false]);
  // The left pane has no open column to invalidate its pending request.
  await update(() => left.panel.set({ browser: false }));
  model.openBrowser = async () => browser.label;
  await update(async () => {
    left.openBrowser();
    browserEvent(model, { label: browser.label, closed: true });
    await Promise.resolve();
  });
  assert.equal(left.panel.state.browser, false);
  assert.equal(right.panel.state.browser, false);
  assert.equal(left.panel.state.tab, "changes");
  assert.equal(left.panel.state.open, true);
  assert.doesNotMatch(text(root), /Opening/);
});

test("a failed placement retries at the same size and stale captures cannot cover the browser", async t => {
  const host = quiet(setup());
  const model = await opened(host, home({ tasks: [task(1)] }));
  model.openTask(1);
  await host.reply("open_task", taskView("one"));
  browserEvent(model, browser);
  const pictures: Array<(value: ArrayBuffer) => void> = [];
  let visible = 0;
  let hidden = 0;
  shell.commands.browser_picture = () => new Promise<ArrayBuffer>(resolve => pictures.push(resolve));
  shell.commands.browser_place = args => {
    if (args.covered) hidden++;
    else if (args.rect && ++visible === 1) throw new Error("placement failed");
  };
  const root = await draw(<BrowserColumn view={pane(model)} />);
  t.after(() => {
    render(null, root);
    delete shell.commands.browser_picture;
    delete shell.commands.browser_place;
  });
  const layout = () => window.dispatchEvent(new window.Event("resize"));
  await waitFor(() => visible >= 1);
  layout();
  await waitFor(() => visible === 2);
  const menu = document.createElement("div");
  menu.className = "modal-layer";
  root.append(menu);
  layout();
  menu.remove();
  layout();
  root.append(menu);
  layout();
  assert.equal(pictures.length, 2);
  pictures[0]!(new ArrayBuffer(0));
  await sleep(0);
  assert.equal(hidden, 0);
  pictures[1]!(new ArrayBuffer(0));
  await waitFor(() => hidden === 1);
  menu.remove();
  layout();
  await waitFor(() => visible >= 4);
});

test("only mounted browsers check streaming updates and the last one cancels pending work", async t => {
  let first = 0;
  let second = 0;
  const stop = watchLayers(() => first++);
  const finish = watchLayers(() => second++);
  document.body.append("one");
  await waitFor(() => second > 0);
  assert.equal(first, second);
  stop();
  const before = first;
  document.body.append("two");
  await waitFor(() => second > before);
  assert.equal(first, before);
  const last = second;
  const request = t.mock.method(globalThis, "requestAnimationFrame", () => 42);
  const cancel = t.mock.method(globalThis, "cancelAnimationFrame", () => {});
  document.body.append("three");
  await waitFor(() => request.mock.callCount() === 1);
  finish();
  assert.deepEqual(cancel.mock.calls[0]?.arguments, [42]);
  document.body.append("four");
  await sleep(20);
  assert.equal(request.mock.callCount(), 1);
  assert.equal(second, last);
});
