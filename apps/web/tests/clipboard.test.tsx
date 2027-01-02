import { click, draw } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { installShell, waitFor } from "./support/shell";
import { modal, dismiss } from "../src/ui/Modal";
import { CopyButton, copyText } from "../src/ui/common";
import { Markdown } from "../src/ui/Markdown";

const shell = installShell();

for (const [name, content] of [
  ["text", <CopyButton text={() => "hello"} />],
  ["code", <Markdown text={"~~~\nhello\n~~~"} />],
] as const) {
  test(`${name} waits for the clipboard and lets the reader retry after failure`, async () => {
    let reject!: (reason: Error) => void;
    shell.commands.copy_text = () => new Promise((_, fail) => { reject = fail; });
    const screen = await draw(content);
    const button = screen.querySelector<HTMLButtonElement>(".copy-button")!;
    await click(button);
    assert.notEqual(button.dataset.tip, "Copied");
    reject(new Error("Clipboard unavailable"));
    await waitFor(() => button.dataset.tip === "Copy failed");
    const copied: unknown[] = [];
    shell.commands.copy_text = args => { copied.push(args.text); };
    await click(button);
    await waitFor(() => button.dataset.tip === "Copied");
    assert.deepEqual(copied, ["hello"]);
  });
}

test("copying from a menu reports failure without replacing an open dialog", async () => {
  shell.commands.copy_text = () => { throw new Error("Clipboard unavailable"); };
  await copyText("a.txt");
  const card = modal.state.card;
  assert.ok(card);
  await copyText("b.txt");
  assert.equal(modal.state.card, card);
  dismiss();
});
