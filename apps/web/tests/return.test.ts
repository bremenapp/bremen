import assert from "node:assert/strict";
import { test } from "node:test";
import { sendsOnReturn } from "../src/ui/sendsOnReturn";

// A message box stand-in: listeners and the dataset the rule uses.
function field() {
  const target = new EventTarget() as EventTarget & { dataset: Record<string, string> };
  target.dataset = {};
  return target;
}
function key(init: Partial<KeyboardEvent>): Event {
  const event = new Event("keydown", { cancelable: true });
  Object.assign(event, { key: "Enter", keyCode: 13, code: "Enter", isComposing: false, shiftKey: false, altKey: false,
    metaKey: false, ctrlKey: false, ...init });
  return event;
}
function input(type: string): Event {
  const event = new Event("beforeinput", { cancelable: true });
  Object.assign(event, { inputType: type, isComposing: false });
  return event;
}
const wait = () => new Promise((done) => setTimeout(done, 0));

test("Return sends; Shift- and Option-Return keep their new line", () => {
  const box = field();
  let sent = 0;
  sendsOnReturn(box as never, () => sent++);
  const plain = key({});
  box.dispatchEvent(plain);
  assert.equal(sent, 1);
  assert.equal(plain.defaultPrevented, true);
  for (const modifier of [{ shiftKey: true }, { altKey: true }, { metaKey: true }]) {
    const event = key(modifier);
    box.dispatchEvent(event);
    assert.equal(event.defaultPrevented, false);
  }
  assert.equal(sent, 1);
});

test("Return while a syllable composes commits it, drops the line break, then sends", async () => {
  const box = field();
  let sent = 0;
  sendsOnReturn(box as never, () => sent++);
  box.dispatchEvent(new Event("compositionstart"));
  assert.equal(box.dataset.composing, "true");
  box.dispatchEvent(key({ isComposing: true, keyCode: 229 }));
  assert.equal(sent, 0);
  const lineBreak = input("insertLineBreak");
  box.dispatchEvent(lineBreak);
  assert.equal(lineBreak.defaultPrevented, true);
  box.dispatchEvent(Object.assign(new Event("compositionend"), { data: "한" }));
  assert.equal(box.dataset.composing, undefined);
  await wait();
  assert.equal(sent, 1);
});

test("a composition that ends before Return sends on that Return", () => {
  const box = field();
  let sent = 0;
  sendsOnReturn(box as never, () => sent++);
  box.dispatchEvent(new Event("compositionstart"));
  box.dispatchEvent(Object.assign(new Event("compositionend"), { data: "글" }));
  box.dispatchEvent(key({}));
  assert.equal(sent, 1);
});

test("while a list is open, a Return that commits a syllable only commits it", async () => {
  const box = field();
  let sent = 0;
  sendsOnReturn(box as never, () => sent++, () => true);
  box.dispatchEvent(new Event("compositionstart"));
  box.dispatchEvent(key({ isComposing: true, keyCode: 229 }));
  box.dispatchEvent(Object.assign(new Event("compositionend"), { data: "파" }));
  await wait();
  assert.equal(sent, 0);
  // A Return the list already took is left alone.
  const taken = key({});
  taken.preventDefault();
  box.dispatchEvent(taken);
  assert.equal(sent, 0);
});

// WebKit's orders, replayed to keep today's behavior: one Return sends the
// Hangul being composed, a modified Return adds a line, a composing keydown
// sends nothing by itself, and the box can be emptied once the message goes.
test("Shift- and Option-Return while composing add a line and send nothing", async () => {
  const box = field();
  let sent = 0;
  sendsOnReturn(box as never, () => sent++);
  for (const modifier of [{ shiftKey: true }, { altKey: true }]) {
    box.dispatchEvent(new Event("compositionstart"));
    const event = key({ isComposing: true, keyCode: 229, ...modifier });
    box.dispatchEvent(event);
    const lineBreak = input("insertLineBreak");
    box.dispatchEvent(lineBreak);
    assert.equal(lineBreak.defaultPrevented, false);
    box.dispatchEvent(Object.assign(new Event("compositionend"), { data: "줄" }));
  }
  await wait();
  assert.equal(sent, 0);
});

for (const signal of [{ isComposing: true, keyCode: 229 }, { isComposing: true }, { keyCode: 229 }]) {
  test(`a composing keydown (${JSON.stringify(signal)}) sends nothing until the composition ends`, async () => {
    const box = field();
    let sent = 0;
    sendsOnReturn(box as never, () => sent++);
    box.dispatchEvent(new Event("compositionstart"));
    const event = key(signal);
    box.dispatchEvent(event);
    // The input method keeps the key.
    assert.equal(event.defaultPrevented, false);
    assert.equal(sent, 0);
    box.dispatchEvent(Object.assign(new Event("compositionend"), { data: "요" }));
    assert.equal(sent, 0);
    await wait();
    assert.equal(sent, 1);
  });
}

test("the box is no longer composing when the message is read, so it can be emptied", async () => {
  const box = field();
  const seen: (string | undefined)[] = [];
  sendsOnReturn(box as never, () => seen.push(box.dataset.composing));
  box.dispatchEvent(new Event("compositionstart"));
  box.dispatchEvent(key({ isComposing: true, keyCode: 229 }));
  box.dispatchEvent(Object.assign(new Event("compositionend"), { data: "ㅈ" }));
  await wait();
  assert.deepEqual(seen, [undefined]);
});

test("the task's box tells Option-Return from Return, also after a syllable composes", async () => {
  const box = field();
  const sent: boolean[] = [];
  sendsOnReturn(box as never, (option) => sent.push(option), () => false, { optionSends: true });
  box.dispatchEvent(key({}));
  box.dispatchEvent(key({ altKey: true }));
  box.dispatchEvent(new Event("compositionstart"));
  box.dispatchEvent(key({ isComposing: true, keyCode: 229, altKey: true }));
  box.dispatchEvent(Object.assign(new Event("compositionend"), { data: "한" }));
  await wait();
  assert.deepEqual(sent, [false, true, true]);
});

test("closing a composer cancels its deferred IME send", async () => {
  const box = field();
  let sent = 0;
  const detach = sendsOnReturn(box as never, () => sent++);
  box.dispatchEvent(new Event("compositionstart"));
  box.dispatchEvent(key({ isComposing: true }));
  box.dispatchEvent(new Event("compositionend"));
  detach();
  await wait();
  assert.equal(sent, 0);
});
