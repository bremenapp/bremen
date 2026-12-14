import assert from "node:assert/strict";
import { test } from "node:test";
import { TaskDrafts } from "../src/app/drafts";
import { addPlanComment, reviews } from "../src/app/review";

test("draft recovery isolates stores and keeps a pending receipt until delivery", () => {
  const data = new Map<string, string>();
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: {
    get length() { return data.size; },
    key: (i: number) => [...data.keys()][i],
    getItem: (k: string) => data.get(k),
    setItem: (k: string, v: string) => data.set(k, v),
    removeItem: (k: string) => data.delete(k),
  } });
  try {
    const before = new TaskDrafts();
    before.open("a");
    before.rewindExplained(1, 42);
    before.remember(1, "one");
    before.attach(1, { name: "a", path: "/a", id: "1" });
    const receipt = before.messageReceipt(1, "one", 7);
    addPlanComment({ task: 2, text: "why", item: { kind: "decision", text: "go", role: null, id: null, state: null } });
    const after = new TaskDrafts();
    assert.deepEqual(after.open("b"), []);
    assert.equal(reviews.state.plan.length, 0);
    assert.deepEqual(after.open("a"), [1]);
    assert.equal(after.attachments(1)[0]?.path, "/a");
    assert.equal(reviews.state.plan[0]?.text, "why");
    assert.deepEqual(after.messageReceipt(1, "one", 8), receipt);
    after.remember(1, "two");
    after.messageDelivered(1);
    after.clearSent(1, "one", true);
    after.forget(2);
    after.open("a");
    assert.equal(after.explainedRewind(1), 42);
    assert.equal(after.text(1), "two");
    assert.deepEqual(after.attachments(1), []);
    assert.equal(reviews.state.plan.length, 0);
    assert.deepEqual(after.open("a", true), []);
    assert.equal(data.size, 0);
  } finally {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else Reflect.deleteProperty(globalThis, "localStorage");
  }
});
