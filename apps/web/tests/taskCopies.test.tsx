// Advanced (E77, core-issues 29): the task copies folder shows its size,
// Clean up… names how many idle copies it removes and how much space that
// frees before it asks, and Copy diagnostics puts the report on the clipboard.
import { all, click, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, quiet, setup, shell } from "./support/app";
import { home, waitFor } from "./support/shell";
import { SettingsScreen } from "../src/screens/Settings";
import { ModalHost } from "../src/ui/Modal";

const copies = (extra: Record<string, unknown> = {}) => ({
  storage: { error: null, task_copies: { measuring: false, total_bytes: 3_400_000_000, idle: [4, 9], idle_bytes: 1_200_000_000, ...extra } },
});
const button = (root: Element, title: string) => all(root, "button").find((b) => text(b) === title) as HTMLButtonElement | undefined;

async function advanced(data: Record<string, unknown>) {
  const host = quiet(setup());
  const model = await opened(host, home(data));
  model.openSettings("advanced");
  const screen = await draw(<><SettingsScreen model={model} /><ModalHost /></>);
  await waitFor(() => host.count("measure_task_copies") === 1, "measure");
  return { host, screen };
}

test("Advanced measures the copies and Clean up asks with the count and size first", async () => {
  const { host, screen } = await advanced(copies());
  await host.reply("measure_task_copies", home(copies()));
  assert.match(text(screen), /tasks\.workspaces · 3\.4 GB/);
  await click(button(screen, "Clean up…"));
  const dialog = screen.querySelector(".dialog");
  assert.match(text(dialog), /Remove 2 task copies\?/);
  assert.match(text(dialog), /free up to 1\.2 GB/);
  assert.match(text(dialog), /Branches stay/);
  assert.equal(host.count("clean_up_task_copies"), 0);
  await click(button(dialog!, "Remove"));
  assert.deepEqual(host.request("clean_up_task_copies").tasks, [4, 9]);
  await host.reply("clean_up_task_copies", { removed: 1, home: home(copies({ idle: [] })) });
  await waitFor(() => text(screen).includes("Removed 1 task copy. Kept 1"), "cleanup result");
});

test("Clean up waits while measuring and when no copy is idle", async () => {
  for (const extra of [{ measuring: true }, { idle: [], idle_bytes: 0 }]) {
    const { host, screen } = await advanced(copies(extra));
    await host.reply("measure_task_copies", home(copies(extra)));
    assert.equal(button(screen, "Clean up…")?.disabled, true);
  }
});

test("Copy diagnostics copies the report", async () => {
  const { host, screen } = await advanced(copies());
  await host.reply("measure_task_copies", home(copies()));
  const copied: unknown[] = [];
  shell.commands.copy_text = (args: unknown) => { copied.push(args); return null; };
  await click(button(screen, "Copy"));
  await waitFor(() => host.count("diagnostics") === 1, "diagnostics");
  await host.reply("diagnostics", { text: "Bremen 1.2.0" });
  await waitFor(() => copied.length === 1, "copy");
  assert.deepEqual(copied[0], { text: "Bremen 1.2.0" });
  await waitFor(() => button(screen, "Copied") !== undefined, "Copied");
});

test("Advanced confirms removal of a disconnected CLI separately from task copies", async () => {
  const data = copies({ cli_bytes: [{ provider: "claude", bytes: 120_000_000 }] });
  const { host, screen } = await advanced(data);
  await host.reply("measure_task_copies", home(data));
  assert.match(text(screen), /120 MB/);
  await click(button(screen, "Remove…"));
  assert.equal(host.count("remove_cli_copy"), 0);
  await click(button(screen.querySelector(".dialog")!, "Remove"));
  assert.equal(host.request("remove_cli_copy").provider, "claude");
  await host.reply("remove_cli_copy", home(copies()));
});

test("a failed request or incomplete scan cannot reuse old cleanup candidates", async () => {
  const { host, screen } = await advanced(copies());
  await host.fail("measure_task_copies", "Unavailable");
  await waitFor(() => !!button(screen, "Try again"));
  assert.equal(button(screen, "Clean up…"), undefined);
  assert.doesNotMatch(text(screen), /3\.4 GB/);
  await click(button(screen, "Try again"));
  await host.reply("measure_task_copies", home(copies({ failed: true, total_bytes: null })));
  await waitFor(() => !!button(screen, "Try again"));
  assert.equal(host.count("clean_up_task_copies"), 0);
  await click(button(screen, "Try again"));
  await host.reply("measure_task_copies", home(copies({ idle: [] })));
  await waitFor(() => text(screen).includes("No task copies are ready"));
  assert.equal(button(screen, "Clean up…")?.disabled, true);
});
