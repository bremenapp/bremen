// A modal card remembers where the keyboard was before the first card.
import assert from "node:assert/strict";
import { test } from "node:test";

test("the opener is read when the first card is presented, and a replacing card keeps it", async () => {
  class FakeElement {}
  const globals = globalThis as unknown as { HTMLElement?: unknown; document?: unknown };
  const saved = { HTMLElement: globals.HTMLElement, document: globals.document };
  const button = new FakeElement();
  const field = new FakeElement();
  const page = { activeElement: button as unknown };
  Object.assign(globals, { HTMLElement: FakeElement, document: page });
  try {
    const { dismiss, modal, present } = await import("../src/ui/Modal");
    present("first");
    assert.equal(modal.state.opener, button);
    // The card's own field takes the focus; the next card still returns to the button.
    page.activeElement = field;
    present("second");
    assert.equal(modal.state.opener, button);
    dismiss();
    assert.equal(modal.state.opener, null);
  } finally {
    Object.assign(globals, saved);
  }
});
