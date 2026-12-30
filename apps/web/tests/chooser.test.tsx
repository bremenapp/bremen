// Each list the chooser opens starts fresh: no search text carried from the
// list before it. Drawn, as the user sees it after ⌘K.
import { all, click, draw, text, type, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { ChooserHost, modelSections, openChooser, openNext, popover } from "../src/ui/Chooser";

import { EffortRow, ModelEffortChip } from "../src/ui/RoleSettings";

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

// E61: a model a newer CLI adds stays in its account's list, greyed with why.
// Picking it asks for the update when there is one to ask for.
test("a model waiting for a newer CLI is listed greyed, and Update is its pick", async () => {
  const model = (name: string) => ({ provider: "codex", account: "default", product: "codex", model: name });
  const capability = { model: model("gpt-5"), account_label: null, effort: null } as unknown as Parameters<typeof modelSections>[0][number];
  let updated = 0;
  const screen = await draw(<ChooserHost />);
  await update(() => openChooser({ width: 260, sections: modelSections([capability], null, () => {}, () => null, [
    { model: model("gpt-6"), reason: "Needs Codex 0.174.0 · automatic updates are off", update: () => { updated++; } },
    { model: model("gpt-6-mini"), reason: "Bremen hasn't verified Codex 0.174.0 yet" },
  ]) }));
  const [, waiting, unverified, extra] = all(screen, "[role=option]") as HTMLButtonElement[];
  assert.ok(waiting && unverified && !extra, "the account lists three models");
  assert.ok(waiting.classList.contains("dimmed"));
  assert.match(text(waiting), /Needs Codex 0\.174\.0 · automatic updates are off.*Update/);
  assert.ok(unverified.disabled, "an unverified release has no Update");
  assert.ok(!text(unverified).includes("Update"));
  await click(waiting);
  assert.equal(updated, 1);
});

test("older matches render in pages and the keyboard can reach the last result", async () => {
  const screen = await draw(<ChooserHost />);
  let picked = "";
  let built = 0;
  const choices = Array.from({ length: 1000 }, (_, i) => ({
    id: String(i), build: () => {
      built++;
      return { id: String(i), title: `Review ${i}`, pick: () => { picked = String(i); } };
    },
  }));
  await update(() => openChooser({
    width: 600, filter: true, palette: true, sections: [],
    loadSearch: async () => () => ({ title: "Older tasks", choices }),
  }));
  const field = search(screen)!;
  await type(field, "review");
  await update(() => {});
  assert.equal(rows(screen).length, 50);
  assert.equal(built, 50);
  await update(() => { screen.querySelectorAll<HTMLButtonElement>("[role=option]")[49]!.focus(); });
  await update(() => { field.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })); });
  assert.equal(field.getAttribute("aria-activedescendant"), all(screen, "[role=option]")[50]?.id);
  await type(field, "review ");
  assert.equal(rows(screen).length, 50);
  const list = screen.querySelector(".chooser-rows")!;
  Object.defineProperty(list, "scrollHeight", { value: 36_000 });
  list.scrollTop = 50 * 36;
  await update(() => { list.dispatchEvent(new window.Event("scroll") as unknown as Event); });
  assert.equal(rows(screen).length, 100);
  for (const key of ["ArrowUp", "Enter"]) {
    await update(() => { field.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })); });
  }
  assert.equal(picked, "999");
  assert.ok(built <= 400, String(built));
});

test("retry an older task search without losing the current query", async () => {
  const screen = await draw(<ChooserHost />);
  let reads = 0;
  await update(() => openChooser({
    width: 600, filter: true, palette: true, sections: [],
    loadSearch: async () => {
      if (++reads === 1) throw new Error("offline");
      return words => ({ choices: [{ id: "1", build: () => ({ id: "1", title: words, pick: () => {} }) }] });
    },
  }));
  const field = search(screen)!;
  await type(field, "first");
  await update(() => {});
  assert.match(text(screen), /Couldn’t search folders for older tasks/);
  await type(field, "second");
  assert.equal(reads, 1);
  await click(screen.querySelector('[role="status"] button'));
  await update(() => {});
  assert.equal(search(screen)?.value, "second");
  assert.deepEqual(rows(screen), ["second"]);
  assert.equal(reads, 2);
});

test("a model with no compatible effort waits for an explicit selection", async () => {
  const model = { provider: "openai", account: "a", product: "codex", model: "next" };
  const saved: unknown[] = [];
  const screen = await draw(<><ModelEffortChip label="Change model" model={{ ...model, model: "old" }} effort="high"
    capabilities={[{ model, effort: { kind: "levels", values: ["low", "medium"] }, speeds: [] }]}
    choose={(chosen, effort) => saved.push({ chosen, effort })} /><ChooserHost /></>);
  await click(screen.querySelector(".model-chip"));
  await click(screen.querySelector("[role=option]"));
  assert.deepEqual(saved, []);
  assert.equal(rows(screen).length, 2);
  await click(screen.querySelector("[role=option]"));
  assert.deepEqual(saved, [{ chosen: model, effort: { kind: "level", value: "low" } }]);
});

test("a limit switch can select the only supported level when the old effort does not fit", async () => {
  const picks: string[] = [];
  const screen = await draw(<EffortRow levels={["low"]} value={null} choose={e => picks.push(e)} />);
  await click(screen.querySelector("[role=radio]"));
  assert.deepEqual(picks, ["low"]);
});

test("Return uses the focused option and arrows resume navigation from it", async () => {
  const screen = await draw(<ChooserHost />);
  const picked: string[] = [];
  const choices = ["task 1", "task 2", "task 3"].map(id => ({ id, title: id, pick: () => { picked.push(id); } }));
  for (const arrow of [false, true]) {
    await update(() => openChooser({ width: 600, filter: true, sections: [{ choices }] }));
    const second = all(screen, "[role=option]")[1]!;
    await update(() => second.focus());
    await update(() => {
      all(screen, "[role=option]")[0]!.dispatchEvent(new MouseEvent("mouseenter"));
    });
    assert.equal(second.classList.contains("active"), true);
    assert.doesNotMatch(second.id, /\s/);
    const press = (key: string) => update(() => {
      document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
    });
    if (arrow) await press("ArrowDown");
    await press("Enter");
  }
  assert.deepEqual(picked, ["task 2", "task 3"]);
});
