import assert from "node:assert/strict";
import { test } from "node:test";
import "./support/dom";
import { settle, waitFor } from "./support/shell";
import { AppModel, shell } from "./support/app";


const { longPasteLines, pasteAttachments, LONG_PASTE_CHARACTERS, LONG_PASTE_LINES } = await import("../src/ui/messageBox");

test("text past the character or line limit counts as long", () => {
  for (const character of ["a", "😀", "한", "👩‍💻"]) {
    assert.equal(longPasteLines(character.repeat(LONG_PASTE_CHARACTERS)), null);
    assert.equal(longPasteLines(character.repeat(LONG_PASTE_CHARACTERS + 1)), 1);
  }
  for (const br of ["\n", "\r", "\r\n"]) {
    const hundred = ("x" + br).repeat(LONG_PASTE_LINES);
    assert.equal(longPasteLines(hundred), null);
    assert.equal(longPasteLines(hundred + "x"), 101);
    assert.equal(longPasteLines(hundred + br), 101);
  }
});

test("a long paste is saved, attached, and its temporary copy removed", async () => {
  const text = "line\n".repeat(200);
  shell.commands.paste_text = () => "/tmp/bremen-paste-1/9/Pasted text, 200 lines.txt";
  const attached: string[] = [];
  const model = new AppModel();
  shell.core = request => {
    assert.equal(request.op, "import_attachment");
    attached.push(String(request.source));
    return { ok: true, data: { id: "a", name: "file", path: "/file", bytes: 1, sha256: "0" } };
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
  assert.deepEqual(shell.calls.find((c) => c.cmd === "paste_text")?.args, { text, lines: 200 });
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
  const model = new AppModel();
  model.trackAttachment = async (_owner, work, finish) => { await finish?.(await work, false); };
  const event = {
    clipboardData: { getData: () => "x".repeat(LONG_PASTE_CHARACTERS + 1), items: [], types: ["text/plain"] },
    preventDefault: () => {},
  };
  const before = shell.calls.length;
  pasteAttachments(event as never, model as never, 1);
  await settle();
  assert.ok(!shell.calls.slice(before).some(c => c.cmd === "core"));
  assert.deepEqual(shell.calls.slice(before).filter(c => c.cmd === "discard_pasted").map(c => c.args), [{ path }]);
});

test("plain text with an image and Files keeps the editor's normal paste", () => {
  const before = shell.calls.length;
  pasteAttachments({
    clipboardData: { getData: () => "caption", items: [{ kind: "file", type: "image/png" }], types: ["Files", "text/plain"] },
    preventDefault: () => assert.fail("the editor should paste the caption"),
  } as never, {} as never, 1);
  assert.equal(shell.calls.length, before);
});

test("a failed long paste restores the selection only while the same text is still there", async () => {
  const model = new AppModel();
  const field = document.createElement("textarea");
  document.body.append(field);
  field.value = "abc";
  field.setSelectionRange(1, 2);
  const text = "x".repeat(5001);
  const paste = () => pasteAttachments({
    currentTarget: field, clipboardData: { getData: () => text }, preventDefault: () => {},
  } as never, model, "new");
  shell.commands.paste_text = () => { throw new Error("save failed"); };
  field.oninput = () => model.setNewRequest(field.value);
  paste();
  await waitFor(() => !model.store.state.importing.length);
  assert.equal(model.store.state.newRequest, "a" + text + "c");
  paste();
  field.value = "edited";
  await waitFor(() => !model.store.state.importing.length);
  assert.equal(field.value, "edited");
  assert.match(model.store.state.error ?? "", /save failed/);
  shell.commands.paste_text = () => "/tmp/long.txt";
  shell.core = () => ({ ok: false, error: "import failed" });
  field.setSelectionRange(0, 6);
  paste();
  await waitFor(() => !model.store.state.importing.length);
  assert.equal(model.store.state.newRequest, text);
  assert.ok(shell.calls.some(c => c.cmd === "discard_pasted" && c.args.path === "/tmp/long.txt"));
  field.remove();
});

test("an unreadable image shows a paste error without changing the draft", async () => {
  const model = new AppModel();
  model.setNewRequest("Keep this");
  shell.commands.paste_attachments = () => null;
  pasteAttachments({
    clipboardData: { getData: () => "", items: [{ kind: "file", type: "image/png" }], types: ["Files"] },
    preventDefault: () => {},
  } as never, model, "new");
  await waitFor(() => !model.store.state.importing.length);
  assert.match(model.store.state.error ?? "", /paste/);
  assert.equal(model.store.state.newRequest, "Keep this");
});
