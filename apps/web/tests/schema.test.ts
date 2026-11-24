import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { arr, int, nullable, obj, optional, str, validate } from "../src/native/schema";
import { ThreadItem, TrunkItem } from "../src/native/types";

test("plain fields are required, nullable ones present, optional ones free", () => {
  const schema = obj({ a: int, b: nullable(str), c: optional(str) });
  assert.doesNotThrow(() => validate(schema, { a: 1, b: null }));
  assert.doesNotThrow(() => validate(schema, { a: 1, b: "x", c: null, extra: true }));
  assert.throws(() => validate(schema, { b: null }), /\.a: expected an integer, got missing/);
  assert.throws(() => validate(schema, { a: 1 }), /\.b: expected a present value or null/);
  assert.throws(() => validate(schema, { a: 1, b: null, c: 3 }), /\.c: expected a string/);
});

// Rust writes thread items in the shape the screens read; this recording is a
// real task's thread, redacted.
test("a recorded Rust thread decodes with the thread schemas", () => {
  const file = new URL("../../crates/app-core/src/thread/fixtures/RecordedTask4Items.json", import.meta.url);
  const values = JSON.parse(readFileSync(file, "utf8")) as unknown[];
  assert.ok(values.length > 10);
  // The recording keeps each item's value; wrap it as the host sends it.
  const items = values.map((value, i) => ({
    id: `item-${i}`, ordinal: i, revision: 1, value, summary_text: null,
    render: { activity: [], work: {}, files: [], streaming: false },
  }));
  const thread = validate(arr(ThreadItem), items);
  // A problem names its cause beside the text it always had; role and Lead
  // items say when the call last produced output.
  const problem = thread.find((item) => "problem" in item.value)?.value;
  assert.ok(problem && "problem" in problem && typeof problem.problem.title === "string");
  assert.ok(thread.some((item) => "branch" in item.value && typeof item.value.branch._0.lastOutputMs === "number"));
  // Items saved before titles keep only their text.
  assert.doesNotThrow(() => validate(TrunkItem, { problem: { id: "event-1", text: "Stopped" } }));
});
