import assert from "node:assert/strict";
import { test } from "node:test";
import { newPanel, stepPaneFile } from "../src/app/pane";
import type { FileChange } from "../src/native/types";

test("⌥⌘↓ and ⌥⌘↑ step through changed files from the list or the open one, stopping at the ends", () => {
  const files = ["a.ts", "b.ts", "c.ts"].map((display_path) => ({ display_path }) as FileChange);
  const panel = newPanel();
  const at = () => { const file = panel.state.file; return file && "path" in file ? file.path : null; };
  stepPaneFile(panel, files, 1);
  assert.equal(at(), "a.ts");
  assert.equal(panel.state.open, true);
  stepPaneFile(panel, files, 1);
  stepPaneFile(panel, files, 1);
  stepPaneFile(panel, files, 1);
  assert.equal(at(), "c.ts");
  stepPaneFile(panel, files, -1);
  assert.equal(at(), "b.ts");
  const fresh = newPanel();
  stepPaneFile(fresh, files, -1);
  assert.equal((fresh.state.file as { path: string }).path, "c.ts");
  stepPaneFile(fresh, [], 1);
  assert.equal((fresh.state.file as { path: string }).path, "c.ts");
});
