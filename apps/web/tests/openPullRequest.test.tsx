// Open PR on a one-role task's result card (E26): the branch heads the card,
// Open PR asks to push like a role's push (E11) with the files Bremen commits
// first, and the card follows the push until the PR line replaces the branch,
// or says why it stopped with what to do.
import { all, click, draw, text, update } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, setup, changes } from "./support/app";
import { execution, field, home, storage, task, view, waitFor } from "./support/shell";
import { Result } from "../src/screens/thread/Result";
import { PushCard } from "../src/screens/PushCard";

const done = { kind: "done", reason: "completed", label: null, detail: null, resets_ms: null };
const quick = { id: "role-1", name: "Quick", symbol: "cursor" };
const plan = { branch: "bremen/1", base: "main", remote: "origin", head: "abc123", commits: [], uncommitted: ["README.md", "notes.txt"] };
const job = (extra: Record<string, unknown>) => ({ id: 4, task_id: 1, branch: "bremen/1", remote: "origin", working: false, stop: null, text: null, ...extra });

async function screen(homeExtra: () => Record<string, unknown>) {
  const host = setup();
  Object.assign(host.auto, {
    home: () => home(homeExtra()), storage: () => storage(), task_execution: () => execution(), diff: () => changes("README.md"),
  });
  const model = await opened(host, home(homeExtra()));
  model.openTask(1);
  await host.reply("open_task", view());
  await waitFor(() => (pane(model).store.state.changes?.files.length ?? 0) > 0, "changes");
  const card = await draw(<><Result task={pane(model)} openFile={() => {}} /><PushCard task={pane(model)} /></>);
  return { host, model, card };
}

test("Open PR asks to push the branch, lists the files Bremen commits, and follows the push", async () => {
  let extra: Record<string, unknown> = { tasks: [task(1, { alone: quick, status: done, title: "Add a greeting" })] };
  const { host, model, card } = await screen(() => extra);
  // Before a PR, the branch heads the card and Open PR ends it.
  assert.match(text(card.querySelector(".result-branch")), /bremen\/1\s*local branch/);
  const open = card.querySelector<HTMLButtonElement>(".result-open-pr");
  assert.equal(text(open), "Open PR");

  await click(open);
  assert.deepEqual(field(host.request("pull_request_plan"), "task_id"), 1);
  await host.reply("pull_request_plan", plan);
  const push = card.querySelector(".push-card");
  assert.match(text(push), /Push to origin and open a PR/);
  assert.match(text(push), /Pushes 1 commit and opens a PR\./);
  assert.match(text(push), /git push -u origin bremen\/1/);
  // The uncommitted files are one line that opens to their paths.
  assert.match(text(push), /2 files not committed · Bremen commits them as “Add a greeting”/);
  assert.equal(all(card, ".push-file").length, 0);
  await click(card.querySelector(".push-files-head"));
  assert.deepEqual(all(card, ".push-file").map(text), ["README.md", "notes.txt"]);

  await click([...all(card, "button")].find((b) => text(b) === "Allow push"));
  const sent = host.request("open_pull_request");
  assert.deepEqual([field(sent, "plan", "head"), field(sent, "title")], ["abc123", "Add a greeting"]);
  extra = { ...extra, pull_request_jobs: [job({ working: true })] };
  await host.reply("open_pull_request", { job: 4 });
  await update(() => model.refreshHome());
  await waitFor(() => /Pushing bremen\/1 to origin/.test(text(card.querySelector(".push-card"))), "pushing");
  assert.equal(card.querySelector<HTMLButtonElement>(".result-open-pr")?.disabled, true);

  // The remote refused: why, Git's lines, and Ask Quick sends them to the role.
  extra = { ...extra, pull_request_jobs: [job({ stop: "push_rejected", text: "! [rejected] bremen/1 (fetch first)" })] };
  await update(() => model.refreshHome());
  await waitFor(() => /origin refused the push/.test(text(card.querySelector(".push-card"))), "refused");
  assert.match(text(card.querySelector(".push-card")), /\[rejected\] bremen\/1 \(fetch first\)/);
  await click([...all(card, "button")].find((b) => text(b) === "Ask Quick"));
  const asked = field(host.request("action"), "action") as Record<string, unknown>;
  assert.equal(asked.action, "message");
  assert.match(String(asked.text), /origin refused the push[\s\S]*\[rejected\] bremen\/1 \(fetch first\)[\s\S]*open the PR again/);
});

test("without GitHub CLI's sign-in the branch is pushed and the card offers the command and Try again", async () => {
  const extra = { tasks: [task(1, { alone: quick, status: done, title: "Add a greeting" })], pull_request_jobs: [job({ stop: "gh_signed_out" })] };
  const { host, card } = await screen(() => extra);
  await click(card.querySelector(".result-open-pr"));
  await host.reply("pull_request_plan", plan);
  await click([...all(card, "button")].find((b) => text(b) === "Allow push"));
  await host.reply("open_pull_request", { job: 4 });
  await waitFor(() => /Pushed bremen\/1 to origin/.test(text(card.querySelector(".push-card"))), "pushed");
  assert.match(text(card.querySelector(".push-card")), /gh auth login/);
  assert.match(text(card.querySelector(".result-branch")), /on origin/);
  await click([...all(card, "button")].find((b) => text(b) === "Try again"));
  assert.equal(host.count("pull_request_plan"), 1);
});

test("once the PR opens its line replaces the branch and Open PR goes", async () => {
  const pr = { number: 8, url: "https://github.com/o/r/pull/8", state: "open", title: "Add a greeting", additions: 1, deletions: 0 };
  const { card } = await screen(() => ({ tasks: [task(1, { alone: quick, status: done, pull_requests: [pr] })] }));
  assert.equal(card.querySelector(".result-branch"), null);
  assert.equal(card.querySelector(".result-open-pr"), null);
  assert.match(text(card.querySelector(".result-pr")), /#8\s*Add a greeting/);
});

test("a team's result card keeps its own footer, without Open PR", async () => {
  const { card } = await screen(() => ({ tasks: [task(1, { status: done })] }));
  assert.equal(card.querySelector(".result-open-pr"), null);
  assert.equal(card.querySelector(".result-branch"), null);
});

test("a push refused because the files changed reads the plan again for the card", async () => {
  const extra = { tasks: [task(1, { alone: quick, status: done, title: "Add a greeting" })] };
  const { host, card } = await screen(() => extra);
  await click(card.querySelector(".result-open-pr"));
  await host.reply("pull_request_plan", plan);
  await click([...all(card, "button")].find((b) => text(b) === "Allow push"));
  await host.fail("open_pull_request", "The task's files changed since you chose Open PR. Choose it again.");
  await host.reply("pull_request_plan", { ...plan, head: "def456", uncommitted: ["README.md", "notes.txt", "more.txt"] });
  await waitFor(() => /3 files not committed/.test(text(card.querySelector(".push-card"))), "new plan");
});

test("a task the role never named commits and opens its PR as the first line cut within 72 characters", async () => {
  const request = "Fix the refund rounding so that partial refunds on discounted orders never lose a cent again\nThe totals report shows the drift.";
  const extra = { tasks: [task(1, { alone: quick, status: done, request })] };
  const { host, card } = await screen(() => extra);
  await click(card.querySelector(".result-open-pr"));
  await host.reply("pull_request_plan", plan);
  const short = "Fix the refund rounding so that partial refunds on discounted orders…";
  assert.match(text(card.querySelector(".push-card")), new RegExp(`Bremen commits them as “${short}”`));
  await click([...all(card, "button")].find((b) => text(b) === "Allow push"));
  assert.equal(field(host.request("open_pull_request"), "title"), short);
});

test("a PR merged on GitHub says where it went and, with GitHub's merge time, how long ago (E20)", async () => {
  const pr = { number: 8, url: "https://github.com/o/r/pull/8", state: "merged", base: "main", title: "Add a greeting", additions: 1, deletions: 0 };
  const timed = await screen(() => ({ tasks: [task(1, { status: done, pull_requests: [{ ...pr, merged_ms: Date.now() - 120_000 }] })] }));
  assert.match(text(timed.card.querySelector(".result-foot")), /Merged into main · 2m ago\s*Archive/);
  const untimed = await screen(() => ({ tasks: [task(1, { status: done, pull_requests: [{ ...pr, merged_ms: null }] })] }));
  assert.match(text(untimed.card.querySelector(".result-foot")), /^Merged into main\s*Archive/);
});
