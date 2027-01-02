import { click, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup, shell, taskView } from "./support/app";
import { waitFor } from "./support/shell";
import { Markdown } from "../src/ui/Markdown";
import { ModalHost } from "../src/ui/Modal";
import { WaitSheet } from "../src/screens/WaitSheet";

async function linkSheet(url: string) {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  const pending = { id: 9, kind: "mcp_elicitation", detail: { params: { mode: "url", url } } };
  await host.reply("open_task", taskView("elicit", { pending }));
  const card = await draw(<WaitSheet task={pane(model)} />);
  return { host, card, primary: card.querySelector<HTMLButtonElement>(".card-primary")! };
}

test("opening an MCP link needs a successful launch and a separate confirmation", async t => {
  let reject!: (error: Error) => void;
  shell.commands.open_url = () => new Promise((_, fail) => { reject = fail; });
  t.after(() => { delete shell.commands.open_url; });
  const { host, card, primary } = await linkSheet("https://example.org/verify");
  await click(primary);
  assert.ok(primary.disabled);
  reject(new Error("No browser"));
  await waitFor(() => text(card).includes("Couldn’t open"));
  assert.equal(text(primary), "Open Link");
  shell.commands.open_url = () => null;
  await click(primary);
  await waitFor(() => text(primary) === "Done");
  assert.equal(host.count("action"), 0);
  await click(primary);
  assert.equal(host.count("action"), 1);
});

test("a broken MCP link never turns into an empty form the user can submit", async () => {
  const { host, card, primary } = await linkSheet("file:///tmp/test");
  assert.ok(primary.disabled);
  assert.match(text(card), /Decline/);
  assert.equal(host.count("action"), 0);
});

test("a rejected browser launch from Markdown tells the user without exposing the URL", async t => {
  shell.commands.open_url = () => { throw new Error("No browser"); };
  t.after(() => { delete shell.commands.open_url; });
  const screen = await draw(<><Markdown text="[Open](https://example.org/private)" /><ModalHost /></>);
  await click(screen.querySelector("a"));
  await waitFor(() => text(screen).includes("Couldn’t open the link"));
  assert.doesNotMatch(text(screen), /private/);
  await click(screen.querySelector(".dialog button"));
});
