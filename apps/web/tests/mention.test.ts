import assert from "node:assert/strict";
import { test } from "node:test";
import { caretOutside, insertMention, knownPaths, mentionAt, mentionRanges, rangeAround, rankEntries } from "../src/app/mention";

const entries = [
  { path: "apps", folder: true },
  { path: "apps/web", folder: true },
  { path: "apps/web/src/main.tsx", folder: false },
  { path: "docs", folder: true },
  { path: "docs/architecture.md", folder: false },
  { path: "README.md", folder: false },
  { path: "scripts/check.sh", folder: false },
];

test("a mention starts at an @ after a space or the start", () => {
  assert.deepEqual(mentionAt("look at @doc", 12), { start: 8, query: "doc" });
  assert.deepEqual(mentionAt("@", 1), { start: 0, query: "" });
  assert.equal(mentionAt("mail me@host", 12), null);
  assert.equal(mentionAt("@done and more", 14), null);
});

test("names that start with the query come first, then names holding it, then paths", () => {
  assert.deepEqual(rankEntries(entries, "arch").map((e) => e.path), ["docs/architecture.md"]);
  assert.deepEqual(rankEntries(entries, "web").map((e) => e.path), ["apps/web", "apps/web/src/main.tsx"]);
  assert.deepEqual(rankEntries(entries, "").slice(0, 3).map((e) => e.path), ["apps", "docs", "README.md"]);
});

test("picking puts the relative path in, a folder with a slash, and a space after", () => {
  const text = "see @arc please";
  const mention = mentionAt(text, 8)!;
  assert.deepEqual(insertMention(text, mention, 8, entries[4]!), { text: "see @docs/architecture.md please", caret: 26, replaced: 9 });
  assert.deepEqual(insertMention("@ap", mentionAt("@ap", 3)!, 3, entries[0]!), { text: "@apps/ ", caret: 7, replaced: 3 });
});

test("picking keeps everything after the query, including punctuation and Korean text", () => {
  for (const rest of [", please", ":결과", "입니다", "\nnext", "  next"]) {
    const next = insertMention("see @abc" + rest, { start: 4, query: "abc" }, 8, { path: "abc.ts", folder: false });
    assert.equal(next.text, "see @abc.ts" + rest);
    assert.equal(next.caret, rest.startsWith(" ") ? 12 : 11);
  }
});

const known = knownPaths(entries);

test("picked paths are found by their @ and only when the folder has them", () => {
  const text = "@apps/web/ and @README.md, @nope.md and @docs";
  assert.deepEqual(mentionRanges(text, known), [
    { start: 0, end: 10, path: "apps/web/", folder: true },
    { start: 15, end: 25, path: "README.md", folder: false },
  ]);
  assert.deepEqual(mentionRanges("see @README.md\n@scripts/check.sh", known).map((r) => [r.start, r.end]), [[4, 14], [15, 32]]);
  // A folder needs its trailing slash.
  assert.deepEqual(mentionRanges("@docs/ @docs", known).map((r) => r.path), ["docs/"]);
  // Text typed right against a pill leaves it whole.
  assert.deepEqual(mentionRanges("Z@docs/architecture.mdZ", known).map((r) => [r.start, r.end, r.path]),
    [[1, 22, "docs/architecture.md"]]);
});

test("the longest picked path includes spaces and does not consume the next mention", () => {
  const file = { path: "docs/Release Notes.md", folder: false };
  const folder = { path: "내 작업", folder: true };
  const paths = knownPaths([...entries, file, folder]);
  const { text, caret } = insertMention("@re", mentionAt("@re", 3)!, 3, file);
  assert.equal(text, "@docs/Release Notes.md ");
  const ranges = mentionRanges(text + "@내 작업/ @README.md", paths);
  assert.deepEqual(ranges.map(r => r.path), [file.path, "내 작업/", "README.md"]);
  assert.equal(caretOutside(ranges, 15, 0), caret - 1);
  assert.equal(caretOutside(ranges, 15, caret), 0);
});

test("a long paste checks only possible lengths and keeps the next path intact", t => {
  const deep = "long/".repeat(170) + "index.md";
  const paths = knownPaths([deep, "file", "a@file"].map(path => ({ path, folder: false })));
  const lookup = t.mock.method(paths.paths, "has");
  const prefix = "@" + "x".repeat(30_000) + " ";
  const ranges = mentionRanges(prefix + "@a@file@file", paths);
  assert.deepEqual(ranges.map(r => r.path), ["a@file", "file"]);
  assert.ok(lookup.mock.callCount() <= 9);
});

test("a caret inside a picked path moves to the edge it came from", () => {
  const ranges = mentionRanges("go @README.md now", known);
  assert.equal(rangeAround(ranges, 3), undefined);
  assert.equal(rangeAround(ranges, 13), undefined);
  assert.equal(rangeAround(ranges, 5)?.path, "README.md");
  assert.equal(caretOutside(ranges, 4, 3), 13);
  assert.equal(caretOutside(ranges, 12, 13), 3);
  assert.equal(caretOutside(ranges, 8, 0), 13);
  assert.equal(caretOutside(ranges, 8, 17), 3);
  assert.equal(caretOutside(ranges, 15, 3), 15);
});

test("later matches displace weaker results without changing the order of ties", () => {
  const files = Array.from({ length: 20 }, (_, i) => ({ path: "docs/file-" + (19 - i), folder: false }));
  const first = { path: "file", folder: false };
  assert.deepEqual(rankEntries([...files, first], "file").map(entry => entry.path),
    ["file", ...Array.from({ length: 11 }, (_, i) => "docs/file-" + i)]);
});
