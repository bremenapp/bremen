import "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { ThreadStore } from "../src/app/thread";
import type { ThreadBatch, ThreadItem } from "../src/native/types";
import { FindMatches, findThread } from "../src/screens/thread/FindBar";
import { ThreadScroll } from "../src/screens/thread/scroll";
import { renderMarkdown } from "../src/ui/Markdown";
import { installShell, userItem } from "./support/shell";

const item = (id: string, ordinal: number, revision = 1) => userItem(id, ordinal, id, revision) as unknown as ThreadItem;
const batch = (items: ThreadItem[], head: number, more: Partial<ThreadBatch> = {}): ThreadBatch =>
  ({ items, deleted: [], total: 100, head_revision: head, has_earlier: true, queued: [], changes_revision: 0, ...more });

test("a window away from the end takes no later items until its pages reach them", () => {
  const thread = new ThreadStore();
  thread.apply(batch([item("x", 90), item("y", 91)], 20), "open");
  thread.apply(batch([item("m", 50), item("n", 51)], 15, { has_later: true }), "window");
  assert.deepEqual(thread.items.map((e) => e.id), ["m", "n"]);
  assert.equal(thread.hasLater, true);
  // The page was read before the last delta: the next poll asks again from it.
  assert.equal(thread.headRevision, 15);
  // A new item below the window would leave a gap; one inside it updates.
  thread.apply(batch([item("n", 51, 2), item("z", 92, 21)], 21, { has_earlier: null }), "changes");
  assert.deepEqual(thread.items.map((e) => e.id), ["m", "n"]);
  assert.equal(thread.entries.get("n")!.revision, 2);
  // Only the latest pages drop on the way back to the end.
  assert.equal(thread.keepLatest(1), false);
  thread.apply(batch([item("o", 52), item("z", 92, 21)], 21, { has_later: false }), "later");
  assert.deepEqual(thread.items.map((e) => e.id), ["m", "n", "o", "z"]);
  assert.equal(thread.hasLater, false);
  thread.apply(batch([item("q", 93, 22)], 22, { has_earlier: null }), "changes");
  assert.deepEqual(thread.items.map((e) => e.id), ["m", "n", "o", "z", "q"]);
});

test("find counts every match over the thread and keeps an item's place when searched again", () => {
  const finds = new FindMatches();
  finds.set([{ id: "a", ordinal: 1, count: 2 }, { id: "b", ordinal: 7, count: 3 }]);
  assert.equal(finds.total, 5);
  finds.at = 3;
  assert.deepEqual(finds.current, { id: "b", ordinal: 7, nth: 1 });
  finds.at = -1;
  assert.equal(finds.current, null);
  finds.set([{ id: "a", ordinal: 1, count: 2 }, { id: "c", ordinal: 5, count: 1 }, { id: "b", ordinal: 7, count: 1 }]);
  // Fewer matches in the item now: its last.
  assert.equal(finds.indexOf("b", 1), 3);
  assert.equal(finds.indexOf("gone", 0), -1);
});

test("the end of a window short of the latest item is not the thread's end", () => {
  const view = new ThreadScroll();
  const element = { scrollTop: 900, scrollHeight: 1500, clientHeight: 600 };
  assert.equal(view.scrolled(element, true), true);
  assert.equal(view.following, false);
  assert.equal(view.wantsLater(element, true), true);
  assert.equal(view.wantsLater(element, false), false);
  assert.equal(view.wantsLater({ ...element, scrollTop: 0 }, true), false);
  view.scrolled(element);
  assert.equal(view.following, true);
});

test("two panes light their own matches and closing one leaves the other's", () => {
  const page = new Map<string, Set<string>>();
  Object.assign(globalThis, {
    CSS: { highlights: page },
    Highlight: class extends Set<string> { constructor(...ranges: string[]) { super(ranges); } },
  });
  const [left, right] = [new FindMatches(), new FindMatches()];
  const ranges = (...names: string[]) => names as unknown as Range[];
  left.light(ranges("l1", "l2"), ranges("l1")[0]!);
  right.light(ranges("r1"), ranges("r1")[0]!);
  assert.deepEqual([...page.get("find")!], ["l1", "l2", "r1"]);
  assert.deepEqual([...page.get("find-now")!], ["l1", "r1"]);
  // Lighting again replaces only that pane's share.
  left.light(ranges("l3"), null);
  assert.deepEqual([...page.get("find")!], ["l3", "r1"]);
  assert.deepEqual([...page.get("find-now")!], ["r1"]);
  left.clear();
  assert.deepEqual([...page.get("find")!], ["r1"]);
  right.clear();
  assert.equal(page.get("find")!.size, 0);
  assert.equal(page.get("find-now")!.size, 0);
});

test("a waiting new query stays new when the saved items change and find searches again", async () => {
  const { queueSearch } = await import("../src/screens/thread/FindBar");
  const typed = queueSearch(null, true, "ab", false);
  assert.deepEqual(queueSearch(typed, true, "ab", true), { text: "ab", again: false });
  assert.deepEqual(queueSearch(queueSearch(null, true, "ab", true), true, "ab", true), { text: "ab", again: true });
  assert.deepEqual(queueSearch(queueSearch(null, true, "a", true), true, "abc", false), { text: "abc", again: false });
  // A new query is running when the saved items change: the search again stays new.
  assert.deepEqual(queueSearch(null, false, "abc", true), { text: "abc", again: false });
  assert.deepEqual(queueSearch(null, true, "abc", true), { text: "abc", again: true });
});

test("find skips the sheet question even outside the loaded page and keeps plain questions", () => {
  const finds = new FindMatches();
  const hits = [{ id: "a", ordinal: 1, count: 1 }, { id: "q", ordinal: Number.MAX_SAFE_INTEGER, count: 2 }];
  finds.set(hits, true);
  assert.equal(finds.total, 1);
  assert.equal(finds.indexOf("q", 0), -1);
  finds.set(hits, false);
  assert.equal(finds.total, 3);
  assert.equal(finds.indexOf("q", 0), 1);
});

test("find highlights the original text when lowercase expands a character", () => {
  const finds = new FindMatches();
  finds.light = () => {};
  finds.open = true;
  finds.at = 0;
  finds.set([{ id: "a", ordinal: 1, count: 1 }]);
  const column = document.createElement("div");
  const row = document.createElement("div");
  row.className = "entry";
  row.dataset.id = "a";
  column.append(row);
  for (const [text, query, expected] of [
    ["İab", "a", "a"], ["İa", "a", "a"], ["İ", "i", "İ"], ["İİ😃한", "😃한", "😃한"],
    ["İstanbul", "i\u0307s", "İs"], ["한글ABC", "abc", "ABC"],
  ] as const) {
    row.textContent = text;
    finds.words = query;
    assert.equal(finds.paint(column)?.toString(), expected);
  }
});

test("find counts and lights visible words across Markdown marks without counting destinations or joining paragraphs", async () => {
  const shell = installShell();
  const source = "**검사** 통과, [검사](https://example.test/hidden) 통과, `검사` 통과. **İ**abc &amp; &#65;BC.\n\n끝\n\n처음";
  shell.core = () => ({ ok: true, data: { matches: [{ id: "m", ordinal: 2, count: 0, markdown: [source] }], next: null } });
  const column = document.createElement("div");
  column.innerHTML = `<div class="entry" data-id="m"><div class="author-head">검사 통과</div><div class="md">${renderMarkdown(source, true, false)}</div></div>`;
  const finds = new FindMatches();
  finds.open = true;
  let marks: Range[] = [];
  finds.light = (all) => { marks = all; };
  for (const [words, expected] of [
    ["검사 통과", ["검사 통과", "검사 통과", "검사 통과"]],
    ["i\u0307ab", ["İab"]], ["abc", ["abc", "ABC"]], ["&", ["&"]],
    ["example.test", []], ["hidden", []], ["끝처음", []], ["**", []],
  ] as const) {
    finds.words = words;
    finds.set(await findThread(1, words, () => true));
    assert.equal(finds.total, expected.length, words);
    finds.at = 0;
    finds.paint(column);
    assert.deepEqual(marks.map((m) => m.toString()), expected, words);
    for (const [at, match] of marks.entries()) {
      finds.at = at;
      const now = finds.paint(column) as Range;
      assert.equal(now.startContainer, match.startContainer);
      assert.equal(now.startOffset, match.startOffset);
    }
  }
});

test("find combines literal and Markdown hits in thread order across pages and stops when the query changes", async () => {
  const shell = installShell();
  const reads: unknown[] = [];
  shell.core = ({ after }) => {
    reads.push(after);
    return { ok: true, data: after === null
      ? { matches: [{ id: "a", ordinal: 9, count: 1, markdown: ["**ab**c abc"] }], next: "a" }
      : { matches: [{ id: "z", ordinal: 1, count: 2 }, { id: "hidden", ordinal: 2, count: 0, markdown: ["[link](https://abc.test)"] }], next: null } };
  };
  assert.deepEqual(await findThread(1, "abc", () => true), [
    { id: "z", ordinal: 1, count: 2 }, { id: "a", ordinal: 9, count: 3 },
  ]);
  assert.deepEqual(reads, [null, "a"]);
  assert.deepEqual(await findThread(1, "abc", () => false), []);
  assert.deepEqual(reads, [null, "a", null]);
});
