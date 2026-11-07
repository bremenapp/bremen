import assert from "node:assert/strict";
import { test } from "node:test";
import { ThreadStore } from "../src/app/thread";
import type { ThreadBatch } from "../src/native/types";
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
