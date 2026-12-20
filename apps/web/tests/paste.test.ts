import assert from "node:assert/strict";
import { test } from "node:test";
import { installShell, settle } from "./support/shell";

const shell = installShell();
const { longPaste, pasteAttachments, LONG_PASTE_CHARACTERS, LONG_PASTE_LINES } = await import("../src/ui/messageBox");

test("text past the character or line limit counts as long", () => {
  assert.equal(longPaste("a".repeat(LONG_PASTE_CHARACTERS)), false);
  assert.equal(longPaste("a".repeat(LONG_PASTE_CHARACTERS + 1)), true);
  assert.equal(longPaste("x\n".repeat(LONG_PASTE_LINES - 1)), false);
  assert.equal(longPaste("x\n".repeat(LONG_PASTE_LINES)), true);
});

test("a long paste is saved, attached, and its temporary copy removed", async () => {
  const text = "line\n".repeat(200);
  shell.commands.paste_text = () => "/tmp/bremen-paste-1/9/Pasted text, 200 lines.txt";
  const attached: string[] = [];
  const model = {
    store: { state: { closing: false } },
    trackAttachment: (_owner: number, work: Promise<unknown>, finish: (value: unknown, current: boolean) => void) =>
      work.then(value => finish(value, true)),
    attach: (path: string, _newTask: boolean, done: () => void) => {
      attached.push(path);
      done();
    },
    failed: () => assert.fail("no error expected"),
  };
  let prevented = false;
  const event = {
    clipboardData: { getData: () => text, items: [], types: ["text/plain"] },
    preventDefault: () => { prevented = true; },
  };
  pasteAttachments(event as never, model as never, 1);
  await settle();
  assert.equal(prevented, true);
  assert.deepEqual(attached, ["/tmp/bremen-paste-1/9/Pasted text, 200 lines.txt"]);
  assert.deepEqual(shell.calls.find((c) => c.cmd === "paste_text")?.args, { text });
  assert.deepEqual(shell.calls.find((c) => c.cmd === "discard_pasted")?.args, { path: attached[0] });
});

test("short text pastes into the box as usual", () => {
  let prevented = false;
  const event = {
    clipboardData: { getData: () => "hello", items: [], types: ["text/plain"] },
    preventDefault: () => { prevented = true; },
  };
  pasteAttachments(event as never, {} as never, 1);
  assert.equal(prevented, false);
});

test("a paste during quit does not create a temporary copy", () => {
  const before = shell.calls.length;
  const event = {
    clipboardData: { getData: () => "x".repeat(LONG_PASTE_CHARACTERS + 1) },
    preventDefault: () => {},
  };
  pasteAttachments(event as never, { store: { state: { closing: true } } } as never, "new");
  assert.equal(shell.calls.length, before);
});

test("trashing during a long paste discards the temporary file without importing it", async () => {
  const path = "/tmp/bremen-paste-2/1/Pasted text.txt";
  shell.commands.paste_text = () => path;
  const model = {
    store: { state: { closing: false } },
    trackAttachment: (_owner: number, work: Promise<unknown>, finish: (value: unknown, current: boolean) => void) =>
      work.then(value => finish(value, false)),
    attach: () => assert.fail("the draft was discarded"),
  };
  const event = {
    clipboardData: { getData: () => "x".repeat(LONG_PASTE_CHARACTERS + 1), items: [], types: ["text/plain"] },
    preventDefault: () => {},
  };
  const before = shell.calls.length;
  pasteAttachments(event as never, model as never, 1);
  await settle();
  assert.deepEqual(shell.calls.slice(before).filter(c => c.cmd === "discard_pasted").map(c => c.args), [{ path }]);
});
