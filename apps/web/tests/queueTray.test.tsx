// The queue above the message box, drawn from what the host sends: a message
// held for the Lead's next wake offers ↑ (send now) beside edit and remove.
import { all, click, draw } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup } from "./support/app";
import { field, view } from "./support/shell";
import { Composer } from "../src/screens/Composer";

const queued = (id: number, text: string, held: boolean) =>
  ({ message_id: id, state: "pending", text, deleted: false, editable: true, delivered_ms: null, attempt_id: null, held });

test("a held queued message shows Send now; one already on its way does not", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([], {
    thread: { items: [], deleted: [], total: 0, head_revision: 1, has_earlier: false, changes_revision: 0,
      queued: [queued(7, "Also check the prices", true), queued(8, "And the totals", false)] },
  }));
  const screen = await draw(<Composer task={pane(model)} openCall={() => {}} back={() => {}} />);
  const lines = all(screen, ".queue-line");
  assert.deepEqual(lines.map((line) => line.querySelector(".queue-text")?.textContent), ["Also check the prices", "And the totals"]);
  const buttons = (line: HTMLElement) => all(line, "button").map((b) => b.getAttribute("aria-label"));
  assert.deepEqual(buttons(lines[0]!), ["Send queued message now", "Edit queued message", "Remove queued message"]);
  assert.deepEqual(buttons(lines[1]!), ["Edit queued message", "Remove queued message"]);
  // ↑ asks the host to send that message now.
  await click(lines[0]!.querySelector("[aria-label='Send queued message now']"));
  const action = field(host.request("action"), "action") as Record<string, unknown>;
  assert.deepEqual([action.action, action.message_id, action.expected_text], ["send_queued_now", 7, "Also check the prices"]);
});
