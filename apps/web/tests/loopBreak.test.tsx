// The question card when the Lead stops roles going back and forth on one
// point (E24): the head says the Lead stopped a loop and how many rounds it
// took; any other question keeps "asks" and no rounds.
import { draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup, taskView } from "./support/app";
import { waitFor } from "./support/shell";
import { WaitSheet } from "../src/screens/WaitSheet";

const options = [
  { label: "Keep it", description: "Throttled as it is", recommended: true },
  { label: "Ask Architecture", description: "Rethink where events come from", recommended: false },
];

async function head(extra: Record<string, unknown>) {
  const host = quiet(setup());
  const model = await opened(host);
  model.openTask(1);
  await host.reply("open_task", taskView("one", { question: "Which way?", question_options: options, ...extra }));
  await waitFor(() => pane(model).store.state.control?.question != null, "question");
  const card = await draw(<WaitSheet task={pane(model)} />);
  return card.querySelector(".wait-head");
}

test("a question that stops a loop says so and counts the rounds", async () => {
  const h = await head({ question_loop_rounds: 3 });
  assert.match(text(h?.querySelector(".card-who")), /stopped a loop$/);
  assert.equal(text(h?.querySelector(".card-meta")), "3 rounds on one point");
});

test("any other question only asks", async () => {
  const h = await head({});
  assert.match(text(h?.querySelector(".card-who")), /asks$/);
  assert.equal(h?.querySelector(".card-meta"), null);
});
