import assert from "node:assert/strict";
import { test } from "node:test";
import { appliedRewind, approvalSummary, ThreadStore, turnFacts } from "../src/app/thread";
import type { ApprovalOutcome, ThreadBatch, TrunkBlock, TrunkBranch } from "../src/native/types";
import { userItem } from "./support/shell";

const batch = (items: unknown[], extra: Partial<ThreadBatch> = {}): ThreadBatch => ({
  items: items as ThreadBatch["items"], deleted: [], total: items.length, head_revision: 1, has_earlier: null, queued: [],
  changes_revision: 0, ...extra,
});

test("open replaces the items; changes keep order by ordinal and drop older revisions", () => {
  const store = new ThreadStore();
  store.apply(batch([userItem("b", 2, "two"), userItem("a", 1, "one")], { head_revision: 2, total: 2, has_earlier: false }), "open");
  assert.deepEqual(store.items.map((e) => e.id), ["a", "b"]);
  store.apply(batch([userItem("a", 1, "one again", 3), userItem("c", 3, "three", 3)], { head_revision: 3, total: 3 }), "changes");
  assert.deepEqual(store.items.map((e) => e.id), ["a", "b", "c"]);
  assert.equal(store.entries.get("a")?.revision, 3);
  // A stale delta is ignored, and so is an older revision of an item.
  store.apply(batch([userItem("a", 1, "old", 2)], { head_revision: 2 }), "changes");
  assert.equal(store.entries.get("a")?.revision, 3);
  // A newly seen live item keeps its first revision.
  assert.equal(store.entries.get("c")?.firstRevision, 3);
});

test("deleted items leave and stay gone until a newer revision", () => {
  const store = new ThreadStore();
  store.apply(batch([userItem("a", 1, "one"), userItem("b", 2, "two")], { head_revision: 1, total: 2 }), "open");
  store.opened_("b").add("fold");
  store.apply(batch([], { deleted: ["b"], head_revision: 2, total: 1 }), "changes");
  assert.deepEqual(store.items.map((e) => e.id), ["a"]);
  // Folds the reader opened go with the item.
  assert.equal(store.opened_("b").size, 0);
  store.apply(batch([userItem("b", 2, "two", 2)], { head_revision: 3, total: 2 }), "changes");
  assert.deepEqual(store.items.map((e) => e.id), ["a"]);
});

test("an earlier page joins above without moving the head revision", () => {
  const store = new ThreadStore();
  store.apply(batch([userItem("c", 3, "three")], { head_revision: 5, total: 3, has_earlier: true }), "open");
  assert.equal(store.hasEarlier, true);
  store.apply(batch([userItem("a", 1, "one"), userItem("b", 2, "two")], { head_revision: 9, total: 3, has_earlier: false }), "earlier");
  assert.deepEqual(store.items.map((e) => e.id), ["a", "b", "c"]);
  assert.equal(store.headRevision, 5);
  assert.equal(store.firstOrdinal, 1);
  assert.equal(store.hasEarlier, false);
});

const lead = (id: string, ordinal: number, text: string, started: number | null, ended: number | null, files: string[] = [], attempt = ordinal) => ({
  id, ordinal, revision: 1, summary_text: null,
  value: { lead: { _0: { attemptID: attempt, model: "m", provider: "claude", kind: "conversation", startedMs: started,
    endedMs: ended, segmentID: id, live: false, blocks: [{ prose: { id: `${id}p`, text, streaming: false, interrupted: false } }] } } },
  render: { activity: [], work: {}, files: files.map((path) => ({ path })), streaming: false },
});

test("each finished turn gets its time, words and files; a running turn gets nothing yet", () => {
  const store = new ThreadStore();
  store.apply(batch([
    userItem("u1", 1, "Fix it"),
    lead("l1", 2, "Looking.", 1_000, 4_000, ["src/a.ts"]),
    lead("l2", 3, "Fixed.", 4_000, 9_500, ["src/b.ts", "src/a.ts"]),
    userItem("u2", 4, "Again"),
    lead("l3", 5, "On it.", 10_000, null),
  ]), "open");
  const running = turnFacts(store.items, true);
  assert.deepEqual([...running.keys()], ["l2"]);
  const first = running.get("l2")!;
  assert.equal(first.ms, 8_500);
  assert.equal(first.markdown, "Looking.\n\nFixed.");
  assert.deepEqual(first.files.map((f) => f.path), ["src/b.ts", "src/a.ts"]);
  // The turn's first run is where its files can be rewound to.
  assert.equal(first.attempt, 2);
  // A page that starts inside a turn may miss the turn's earlier runs.
  assert.equal(turnFacts(store.items.slice(2), true).get("l2")?.attempt, null);
  // Once stopped the last turn closes, but a run without an end has no time.
  const stopped = turnFacts(store.items, false);
  assert.equal(stopped.get("l3")?.ms, null);
  assert.equal(stopped.get("l3")?.markdown, "On it.");
});

test("a past turn keeps its own rewind target after a team takes over", () => {
  const store = new ThreadStore();
  const solo = lead("solo", 2, "Fixed", 1, 2);
  Object.assign(solo.value.lead._0, { rewindRole: "Quick" });
  store.apply(batch([userItem("u", 1, "Fix"), solo, userItem("v", 3, "Review"), lead("team", 4, "Done", 3, 4)]), "open");
  const facts = turnFacts(store.items, false);
  assert.equal(facts.get("solo")?.rewindRole, "Quick");
  assert.equal(facts.get("team")?.rewindRole, null);
});

test("a turn rewinds from the first run that started after its message, never from a run an earlier turn began", () => {
  // The second message came while run 7 worked: the journal keeps it where it
  // arrived, so run 7's later part shows under it, before the run it started.
  const queued = [
    userItem("u1", 1, "Build it"),
    lead("a", 2, "Building.", 1_000, 5_000, ["src/a.ts"], 7),
    userItem("u2", 3, "Also the form"),
    lead("b", 4, "Built.", 1_000, 5_000, ["src/b.ts"], 7),
    lead("c", 5, "Form done.", 6_000, 8_000, ["src/form.ts"], 8),
  ];
  const store = new ThreadStore();
  store.apply(batch(queued), "open");
  const facts = turnFacts(store.items, false);
  assert.equal(facts.get("a")?.attempt, 7);
  assert.equal(facts.get("c")?.attempt, 8, "Rewinding the second turn must not take the first turn with it");
  // The message joined the run in flight and no run started for it: no snapshot stands before this turn.
  const joined = new ThreadStore();
  joined.apply(batch(queued.slice(0, 4)), "open");
  assert.equal(turnFacts(joined.items, false).get("b")?.attempt, null);
  // With earlier items not loaded, a turn's first run counts only once a run
  // before its message is loaded to show which run was in flight.
  const page = new ThreadStore();
  page.apply(batch(queued.slice(2), { has_earlier: true }), "open");
  assert.equal(turnFacts(page.items, false, null, true).get("c")?.attempt, null);
  const wider = new ThreadStore();
  wider.apply(batch(queued.slice(1), { has_earlier: true }), "open");
  assert.equal(turnFacts(wider.items, false, null, true).get("c")?.attempt, 8);
  // The first line of the turn's message names its button.
  assert.equal(facts.get("c")?.asked, "Also the form");
});

test("a rewind takes back the files of the runs from the rewound call until the rewind, and Undo gives them back", () => {
  const store = new ThreadStore();
  store.apply(batch([
    userItem("u1", 1, "Build it"),
    lead("l2", 2, "Drafted.", 1_000, 2_000, ["drafts/a.html"]),
    lead("l3", 3, "Built.", 2_000, 3_000, ["src/Teaser.tsx", "drafts/a.html"]),
    lead("l4", 4, "Again.", 6_000, 7_000, ["src/Home.tsx"]),
  ]), "open");
  const status = (phase: "restore" | "undo", applied: boolean) => ({
    checkpoint_id: 10, role: "Design", later_calls: 0, execution_started: true,
    checkpoint: { id: 10, task_id: 1, created_ms: 5_000, workspace_revision: "r",
      workspace_snapshot: { phase, restore: { attempt_id: 3, target_commit: "c", pending: false, applied } } },
  });
  // Run 3 is rewound; run 2 kept drafts/a.html, and run 4 came after the rewind.
  const facts = turnFacts(store.items, false, appliedRewind(status("restore", true))).get("l4")!;
  assert.deepEqual(facts.files.map((f) => f.path), ["drafts/a.html", "src/Home.tsx"]);
  assert.equal(facts.rewound, 1);
  assert.equal(appliedRewind(status("undo", true)), null);
  assert.equal(appliedRewind(status("restore", false)), null);
});

const item = (ordinal: number, revision: number, text = "Saved") => userItem(`item-${ordinal}`, ordinal, text, revision);
const page = (items: unknown[], head: number, extra: Partial<ThreadBatch> = {}) =>
  batch(items, { head_revision: head, total: 20, has_earlier: null, ...extra });
const text = (store: ThreadStore, id: string) => (store.entries.get(id)?.value as { user?: { text: string } }).user?.text;

test("an opening page has no first revisions; a live item keeps the revision it first arrived at", () => {
  const store = new ThreadStore();
  store.apply(page([item(9, 9), item(10, 10)], 10, { has_earlier: true }), "open");
  assert.deepEqual(store.order, ["item-9", "item-10"]);
  assert.equal(store.headRevision, 10);
  assert.ok(store.items.every((e) => e.firstRevision === 0));
  store.apply(page([item(9, 11, "Updated"), item(11, 11)], 11), "changes");
  assert.equal(text(store, "item-9"), "Updated");
  assert.equal(store.entries.get("item-9")?.firstRevision, 0);
  assert.equal(store.entries.get("item-11")?.firstRevision, 11);
});

test("an earlier page cannot consume unseen changes past the head, nor replace a newer item", () => {
  const store = new ThreadStore();
  store.apply(page([item(9, 9), item(10, 10)], 10, { has_earlier: true }), "open");
  store.apply(page([item(9, 11, "Updated"), item(11, 11)], 11), "changes");
  store.apply(page([item(7, 7), item(8, 12), item(9, 9)], 12, { has_earlier: true }), "earlier");
  assert.deepEqual(store.order, ["item-7", "item-8", "item-9", "item-10", "item-11"]);
  assert.equal(store.headRevision, 11);
  assert.equal(store.entries.get("item-9")?.revision, 11);
  assert.equal(store.entries.get("item-8")?.firstRevision, 0);
});

test("a delayed earlier page cannot resurrect a deleted item, and an older delta is ignored", () => {
  const store = new ThreadStore();
  store.apply(page([item(9, 9), item(10, 10)], 10, { has_earlier: true }), "open");
  store.apply(page([item(9, 11)], 11), "changes");
  store.apply(page([], 13, { deleted: ["item-9"] }), "changes");
  store.apply(page([item(9, 12)], 12, { has_earlier: true }), "earlier");
  assert.equal(store.entries.get("item-9"), undefined);
  store.apply(page([item(15, 10)], 10), "changes");
  assert.equal(store.entries.get("item-15"), undefined);
  assert.equal(store.headRevision, 13);
});

test("a delta older than an earlier page cannot shrink the known total", () => {
  const store = new ThreadStore();
  store.apply(page([item(9, 9), item(10, 10)], 10, { has_earlier: true, total: 3 }), "open");
  store.apply(page([item(7, 7), item(8, 8)], 12, { has_earlier: true, total: 6 }), "earlier");
  assert.equal(store.hasEarlier, true);
  assert.equal(store.total, 6);
  assert.equal(store.headRevision, 10);
  store.apply(page([], 11, { total: 3 }), "changes");
  assert.equal(store.hasEarlier, true);
  assert.equal(store.total, 6);
});

test("a row's opened folds survive its revisions and clear when it is deleted", () => {
  const store = new ThreadStore();
  store.apply(page([item(10, 10)], 10), "open");
  const state = store.opened_("item-10");
  state.add("work");
  state.add("instructions");
  store.apply(page([item(10, 14, "More")], 14), "changes");
  assert.equal(store.opened_("item-10"), state);
  assert.deepEqual([...state], ["work", "instructions"]);
  store.apply(page([], 15, { deleted: ["item-10"] }), "changes");
  assert.notEqual(store.opened_("item-10"), state);
  assert.equal(store.opened_("item-10").size, 0);
});

test("an unchanged delta keeps the same items, so screens do not redraw", () => {
  const store = new ThreadStore();
  store.apply(page([item(1, 1)], 1), "open");
  const items = store.items;
  const version = store.version;
  store.apply(page([item(1, 1)], 1), "changes");
  assert.equal(store.items, items);
  assert.equal(store.version, version);
});



test("back at the end, only the latest items stay and the rest come back a page at a time", () => {
  const store = new ThreadStore();
  store.apply(batch([3, 4, 5].map((n) => userItem(`i${n}`, n, `${n}`)), { head_revision: 5, total: 5, has_earlier: true }), "open");
  store.apply(batch([1, 2].map((n) => userItem(`i${n}`, n, `${n}`)), { head_revision: 5, total: 5, has_earlier: false }), "earlier");
  store.opened_("i1").add("fold");
  assert.equal(store.keepLatest(2), true);
  assert.deepEqual(store.items.map((e) => e.id), ["i4", "i5"]);
  assert.equal(store.hasEarlier, true);
  assert.equal(store.firstOrdinal, 4);
  // Nothing more to drop.
  assert.equal(store.keepLatest(2), false);
  // A change to a dropped item waits for its page instead of joining above a gap.
  store.apply(batch([userItem("i2", 2, "two again", 6), userItem("i6", 6, "six", 6)], { head_revision: 6, total: 6 }), "changes");
  assert.deepEqual(store.items.map((e) => e.id), ["i4", "i5", "i6"]);
  store.apply(batch([1, 2, 3].map((n) => userItem(`i${n}`, n, `${n}`, n === 2 ? 6 : 1)), { head_revision: 6, total: 6, has_earlier: false }), "earlier");
  assert.deepEqual(store.items.map((e) => e.id), ["i1", "i2", "i3", "i4", "i5", "i6"]);
  assert.equal(store.entries.get("i2")?.revision, 6);
  // The reader's open folds come back with the row.
  assert.equal(store.opened_("i1").has("fold"), true);
});

test("a role call's line counts the answers its requests got, direct replies included", () => {
  const answer = (id: string, outcome: ApprovalOutcome, question = false): TrunkBlock =>
    ({ approval: { id, outcome, verb: outcome, asked: "cargo test", question, reply: null } });
  const branch = (blocks: TrunkBlock[], replies: TrunkBranch[] = []): TrunkBranch => ({
    attemptID: 1, title: "Fix it", role: "Builder", symbol: "code", model: "m", provider: "openai",
    state: "done", redo: 0, blocks, replies: replies.length ? [{ id: 1, question: "Again?", attempts: replies }] : [],
  } as unknown as TrunkBranch);
  assert.equal(approvalSummary(branch([])), null);
  assert.equal(approvalSummary(branch([answer("a", "allowed")])), "Allowed 1 request");
  const reply = branch([answer("d", "allowed"), answer("e", "withdrawn")]);
  assert.equal(
    approvalSummary(branch([answer("a", "allowed"), { work: { id: "w", steps: [answer("b", "declined")] } }, answer("c", "cancelled")], [reply])),
    "Allowed 2 requests · Declined 1 · Cancelled 1 · Withdrawn 1",
  );
  assert.equal(approvalSummary(branch([answer("a", "declined")])), "Declined 1 request");
  // Questions follow the requests with their own noun; a declined form is a question's.
  const asked = [answer("a", "allowed"), answer("b", "answered", true), answer("c", "skipped", true), answer("d", "declined", true)];
  assert.equal(approvalSummary(branch(asked, [branch([answer("e", "answered", true)])])),
    "Allowed 1 request · Answered 2 questions · Skipped 1 · Declined 1");
  assert.equal(approvalSummary(branch([answer("a", "skipped", true)])), "Skipped 1 question");
});

test("a fold opened from outside its row gives the row a new set, so the row redraws", () => {
  const thread = new ThreadStore();
  const before = thread.opened_("review");
  assert.equal(thread.open("review", "loop"), true);
  assert.notEqual(thread.opened_("review"), before);
  assert.ok(thread.opened_("review").has("loop"));
  assert.equal(thread.open("review", "loop"), false, "already open");
});

test("dropping old items forgets what the store kept about them, except open folds", () => {
  const store = new ThreadStore();
  store.apply(batch([1, 2, 3, 4, 5].map((n) => userItem(`i${n}`, n, `${n}`)), { head_revision: 5, total: 5, has_earlier: false }), "open");
  store.opened_("i1").add("fold");
  store.opened_("i2");
  assert.equal(store.keepLatest(2), true);
  const inner = store as unknown as { seen: Set<string>; states: Map<string, Set<string>> };
  assert.deepEqual([...inner.seen].sort(), ["i4", "i5"]);
  assert.equal(inner.states.has("i1"), true);
  assert.equal(inner.states.has("i2"), false);
});
