import assert from "node:assert/strict";
import { test } from "node:test";
import { insertMention, mentionAt, rankEntries } from "../src/app/mention";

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
  assert.deepEqual(insertMention(text, mention, 8, entries[4]!), { text: "see @docs/architecture.md please", caret: 26 });
  assert.deepEqual(insertMention("@ap", mentionAt("@ap", 3)!, 3, entries[0]!), { text: "@apps/ ", caret: 7 });
});
