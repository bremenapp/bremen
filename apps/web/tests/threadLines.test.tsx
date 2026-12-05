// System lines in the conversation, drawn from what the host sends.
import { all, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup } from "./support/app";
import { userItem, view } from "./support/shell";
import { Thread } from "../src/screens/thread/Thread";

const lead = (id: string, ordinal: number, words: string, started: number, ended: number) => ({
  id, ordinal, revision: 1, summary_text: null,
  value: { lead: { _0: { attemptID: ordinal, model: "m", provider: "claude", kind: "conversation", startedMs: started,
    endedMs: ended, segmentID: id, live: false, blocks: [{ prose: { id: `${id}p`, text: words, streaming: false, interrupted: false } }] } } },
  render: { activity: [], work: {}, files: [], streaming: false },
});
const notice = (id: string, ordinal: number, words: string) => ({
  id, ordinal, revision: 1, summary_text: null, value: { notice: { id, text: words } },
  render: { activity: [], work: {}, files: [], streaming: false },
});

test("a team switch shows one quiet line in the conversation", async () => {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", view([
    userItem("u1", 1, "Fix the totals"),
    lead("l1", 2, "Fixed.", 1_000, 4_000),
    notice("n1", 3, "Switched to Helpers"),
  ]));
  const screen = await draw(<Thread task={pane(model)} alone={null} openRole={() => {}} />);
  assert.deepEqual(all(screen, ".notice-line").map(text), ["Switched to Helpers"]);
});
