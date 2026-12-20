import assert from "node:assert/strict";
import { test } from "node:test";
import { knownPaths, mentionRanges } from "../src/app/mention";
import { pillDeletion, pillEditing } from "../src/ui/pillEditing";
import { sendsOnReturn } from "../src/ui/sendsOnReturn";

const known = knownPaths([
  { path: "README.md", folder: false }, { path: "docs", folder: true },
  { path: "docs/Release Notes.md", folder: false },
]);

// A textarea stand-in that does what WebKit does by default when an event is
// not cancelled, and keeps an undo stack for the delete command.
function box(value: string) {
  const target = new EventTarget();
  const undo: string[] = [];
  const field = Object.assign(target, {
    value,
    selectionStart: value.length,
    selectionEnd: value.length,
    dataset: {} as Record<string, string>,
    setSelectionRange(start: number, end: number) {
      field.selectionStart = start;
      field.selectionEnd = end;
    },
    ownerDocument: {
      execCommand(command: string) {
        assert.equal(command, "delete");
        // The command's own deletion goes through beforeinput too.
        if (!field.dispatchEvent(input("deleteContentBackward"))) return true;
        undo.push(field.value);
        cut(field.selectionStart, field.selectionEnd);
        return true;
      },
    },
  });
  const cut = (start: number, end: number) => {
    field.value = field.value.slice(0, start) + field.value.slice(end);
    field.setSelectionRange(start, start);
  };
  pillEditing(field as never, () => mentionRanges(field.value, known));
  sendsOnReturn(field as never, () => {});
  return {
    field,
    undo,
    // WebKit moves the caret, then says so.
    caretTo(at: number) {
      field.setSelectionRange(at, at);
      field.dispatchEvent(new Event("selectionchange"));
    },
    // One Backspace with the Korean input source and nothing composed: the
    // input method takes the key, so keydown says 229 and the deletion follows.
    backspace() {
      field.dispatchEvent(key({ key: "Backspace", code: "Backspace", keyCode: 229 }));
      const deletion = input("deleteContentBackward");
      if (field.dispatchEvent(deletion)) {
        const at = field.selectionStart;
        if (at === field.selectionEnd) cut(Math.max(0, at - 1), at);
        else cut(at, field.selectionEnd);
      }
      field.dispatchEvent(key({ key: "Backspace", code: "Backspace", keyCode: 8 }, "keyup"));
    },
    // One Backspace while a syllable is composed: the input method edits it.
    backspaceComposing(next: string) {
      field.dispatchEvent(key({ key: "Backspace", code: "Backspace", keyCode: 229, isComposing: true }));
      const deletion = Object.assign(input("deleteCompositionText"), { isComposing: true });
      field.dispatchEvent(deletion);
      const at = field.value.length - 1;
      field.value = field.value.slice(0, at) + next;
      field.setSelectionRange(field.value.length, field.value.length);
      if (next === "") field.dispatchEvent(Object.assign(new Event("compositionend"), { data: "" }));
    },
    // The Delete key with nothing composed.
    forwardDelete() {
      field.dispatchEvent(key({ key: "Delete", code: "Delete", keyCode: 229 }));
      if (field.dispatchEvent(input("deleteContentForward"))) cut(field.selectionStart, field.selectionStart + 1);
    },
  };
}
function key(init: Partial<KeyboardEvent>, type = "keydown"): Event {
  const event = new Event(type, { cancelable: true });
  Object.assign(event, { isComposing: false, shiftKey: false, altKey: false, metaKey: false, ctrlKey: false, ...init });
  return event;
}
function input(inputType: string): Event {
  return Object.assign(new Event("beforeinput", { cancelable: true }), { inputType, isComposing: false });
}

test("Backspace from the end of @README.md 안녕 with the Korean input source takes the pill whole", () => {
  const { field, backspace, backspaceComposing, undo } = box("@README.md 안");
  // 녕 is still composed.
  field.dataset.composing = "true";
  field.value += "녕";
  field.setSelectionRange(field.value.length, field.value.length);
  backspaceComposing("녀");
  backspaceComposing("ㄴ");
  backspaceComposing("");
  assert.equal(field.value, "@README.md 안");
  assert.equal(field.dataset.composing, undefined);
  backspace();
  backspace();
  assert.equal(field.value, "@README.md");
  backspace();
  assert.equal(field.value, "");
  // One undo step holds the whole pill.
  assert.deepEqual(undo, ["@README.md"]);
});

test("Backspace and Undo keep a file name with spaces together", () => {
  const { field, backspace, undo } = box("see @docs/Release Notes.md");
  backspace();
  assert.equal(field.value, "see ");
  assert.deepEqual(undo, ["see @docs/Release Notes.md"]);
});

test("Delete at a pill's start takes it whole, and a deletion away from a pill is left alone", () => {
  const { field, forwardDelete, backspace } = box("go @README.md now");
  field.setSelectionRange(3, 3);
  forwardDelete();
  assert.equal(field.value, "go  now");
  assert.equal(field.selectionStart, 3);
  backspace();
  assert.equal(field.value, "go now");
});

test("a deletion while a syllable is composed is the input method's", () => {
  const { field } = box("@README.md");
  field.dataset.composing = "true";
  const deletion = input("deleteContentBackward");
  field.dispatchEvent(deletion);
  assert.equal(deletion.defaultPrevented, false);
});

test("the caret never stops inside a pill, from arrows, clicks or keys the input method took", () => {
  const { field, caretTo } = box("go @README.md now");
  // ← from the pill's end lands inside, and leaves at its start.
  caretTo(12);
  assert.equal(field.selectionStart, 3);
  // → from its start leaves at its end.
  caretTo(4);
  assert.equal(field.selectionStart, 13);
  // A click in the middle from after the pill goes to the start, and from
  // before it to the end.
  caretTo(16);
  caretTo(8);
  assert.equal(field.selectionStart, 3);
  caretTo(0);
  caretTo(8);
  assert.equal(field.selectionStart, 13);
  // While a syllable is composed the caret is the input method's.
  field.dataset.composing = "true";
  caretTo(8);
  assert.equal(field.selectionStart, 8);
});

test("a deletion that would cut into a pill grows to cover it", () => {
  const ranges = mentionRanges("go @README.md now", known);
  assert.deepEqual(pillDeletion(ranges, 13, 13, "deleteContentBackward"), { start: 3, end: 13 });
  assert.deepEqual(pillDeletion(ranges, 13, 13, "deleteWordBackward"), { start: 3, end: 13 });
  assert.deepEqual(pillDeletion(ranges, 3, 3, "deleteContentForward"), { start: 3, end: 13 });
  assert.equal(pillDeletion(ranges, 3, 3, "deleteContentBackward"), null);
  assert.equal(pillDeletion(ranges, 13, 13, "insertText"), null);
  // A selection from "go" into the pill takes the rest of the pill.
  assert.deepEqual(pillDeletion(ranges, 0, 6, "deleteContentBackward"), { start: 0, end: 13 });
  assert.deepEqual(pillDeletion(ranges, 8, 17, "deleteContentForward"), { start: 3, end: 17 });
  // Cutting copies first, so it is left as it is.
  assert.equal(pillDeletion(ranges, 8, 17, "deleteByCut"), null);
  assert.equal(pillDeletion(ranges, 3, 13, "deleteContentBackward"), null);
});
