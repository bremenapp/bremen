// Each list the chooser opens starts fresh: no search text, row or place
// carried from the list before it.
import assert from "node:assert/strict";
import { test } from "node:test";

test("a list opened from a pick, or opened again, is a new list", async () => {
  class FakeElement {}
  const globals = globalThis as unknown as { HTMLElement?: unknown; document?: unknown; DOMRect?: unknown; window?: unknown };
  const saved = { HTMLElement: globals.HTMLElement, document: globals.document, DOMRect: globals.DOMRect, window: globals.window };
  class FakeRect {
    constructor(readonly left = 0, readonly top = 0, readonly width = 0, readonly height = 0) {}
    get right() { return this.left + this.width; }
    get bottom() { return this.top + this.height; }
  }
  Object.assign(globals, {
    HTMLElement: FakeElement, document: { activeElement: null }, DOMRect: FakeRect,
    window: { innerWidth: 1280, innerHeight: 800 },
  });
  try {
    const { openChooser, openNext, popover } = await import("../src/ui/Chooser");
    const teams = [{ choices: [{ id: "builders", title: "Builders", pick: () => {} }] }];
    const palette = [{ choices: [{ id: "pick", title: "Pick a saved team", pick: () => openNext({ sections: teams }) }] }];
    openChooser({ width: 560, palette: true, sections: palette });
    const first = popover.state.open;
    // Pick a saved team: the palette closes and the team list opens in one step.
    first!.sections[0]!.choices[0]!.pick();
    const next = popover.state.open;
    assert.equal(next?.sections, teams);
    assert.notEqual(next?.serial, first?.serial, "the team list does not keep the palette's search");
    // ⌘K again while a list is open starts a new palette too.
    openChooser({ width: 560, palette: true, sections: palette });
    assert.notEqual(popover.state.open?.serial, next?.serial);
  } finally {
    Object.assign(globals, saved);
  }
});
