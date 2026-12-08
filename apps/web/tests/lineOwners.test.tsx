// The task's diff names who wrote it (E28, E29): a hunk whose added lines one
// role wrote shows that role, a hunk mixing roles or others' lines shows none,
// and the comment box on a role's line says the role wrote it.
import { all, click, draw, text, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { DiffView, type LineRole } from "../src/ui/DiffView";

const patch = [
  "diff --git a/a.ts b/a.ts",
  "--- a/a.ts",
  "+++ b/a.ts",
  "@@ -1,2 +1,3 @@ first",
  " one",
  "+two",
  " three",
  "@@ -10,2 +11,4 @@ second",
  " ten",
  "+eleven",
  "+twelve",
  " thirteen",
  "",
].join("\n");
const coding: LineRole = { name: "Coding", symbol: "code" };
const review: LineRole = { name: "Review", symbol: "shield_check" };

test("a hunk one role wrote names it; a hunk with other writers names no one", async () => {
  const view = await draw(<DiffView patch={patch} owners={new Map([[2, coding], [12, coding], [13, review]])} />);
  assert.deepEqual(all(view, ".diff-hunk").map((h) => text(h.querySelector(".diff-hunk-by"))), ["Coding", ""]);
});

test("the comment box on a role's line says the role wrote it", async () => {
  const basis = { kind: "task", baseline: "base", baseBranch: null } as const;
  const view = await draw(<DiffView patch={patch} owners={new Map([[2, coding]])} review={{ task: 1, path: "a.ts", basis }} />);
  await click(all(view, "button").find((b) => b.getAttribute("aria-label") === "Comment on line 2"));
  assert.match(text(view), /Coding wrote this line/);
});

// While the task works, Changes refreshes every second; the writers of an open
// file are read when it opens and again only once its patch settles. An idle
// task reads a new patch at once.
async function probe(running: boolean) {
  const { opened, pane, quiet, setup, taskView } = await import("./support/app");
  const { waitFor } = await import("./support/shell");
  const { useLineOwners } = await import("../src/screens/panel/Changes");
  const { useState } = await import("preact/hooks");
  const host = quiet(setup());
  host.auto.line_owners = () => [];
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one", { running }));
  await waitFor(() => pane(model).store.state.control !== null, "control");
  const file = (patch: string) => ({ path: [97], display_path: "a.ts", status: "modified", additions: 1, deletions: 0, patch, patch_omitted: false });
  let setPatch: (patch: string) => void = () => {};
  function Probe() {
    const [patch, set] = useState("one");
    setPatch = set;
    useLineOwners(pane(model), file(patch) as never);
    return null;
  }
  await draw(<Probe />);
  return { host, change: (patch: string) => update(() => setPatch(patch)) };
}

test("a working task reads an open file's writers again only once its patch settles", async () => {
  const { host, change } = await probe(true);
  assert.equal(host.sentCount("line_owners"), 1);
  await change("two");
  await change("three");
  await new Promise((r) => setTimeout(r, 1000));
  assert.equal(host.sentCount("line_owners"), 1);
  await new Promise((r) => setTimeout(r, 4500));
  assert.equal(host.sentCount("line_owners"), 2);
});

test("an idle task reads a new patch's writers at once", async () => {
  const { host, change } = await probe(false);
  await change("two");
  assert.equal(host.sentCount("line_owners"), 2);
});
