// Each list the chooser opens starts fresh: no search text carried from the
// list before it. Drawn, as the user sees it after ⌘K.
import { all, click, draw, text, type, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { ChooserHost, openChooser, openNext, popover } from "../src/ui/Chooser";

const teams = [{ choices: [
  { id: "builders", title: "Builders", pick: () => {} },
  { id: "helpers", title: "Helpers", pick: () => {} },
] }];
// The ⌘K palette's team row opens the saved teams in its place, as Sidebar's goToTask does.
function palette(): void {
  openChooser({
    width: 600, filter: true, palette: true, filterPrompt: "Go to a task or action",
    sections: [{ title: "Actions", choices: [
      { id: "newTask", title: "New task", pick: () => {} },
      { id: "pickTeam", title: "Pick a saved team", pick: () => openNext({ filterPrompt: "Filter teams", sections: teams }) },
    ] }],
  });
}
const rows = (screen: HTMLElement) => all(screen, "[role=option]").map(text);
const search = (screen: HTMLElement) => screen.querySelector<HTMLInputElement>(".chooser-filter input");

test("Pick a saved team shows every team, not the palette's search", async () => {
  const screen = await draw(<ChooserHost />);
  await update(palette);
  await type(search(screen), "team");
  assert.deepEqual(rows(screen), ["Pick a saved team"]);
  await click(all(screen, "[role=option]")[0]);
  assert.ok(popover.state.open, "the team list is open");
  assert.deepEqual(rows(screen), ["Builders", "Helpers"]);
});

test("⌘K again starts with an empty search", async () => {
  const screen = await draw(<ChooserHost />);
  await update(palette);
  await type(search(screen), "new");
  assert.deepEqual(rows(screen), ["New task"]);
  await update(palette);
  assert.equal(search(screen)?.value, "");
  assert.deepEqual(rows(screen), ["New task", "Pick a saved team"]);
});
