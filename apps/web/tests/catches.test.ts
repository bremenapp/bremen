import assert from "node:assert/strict";
import { test } from "node:test";
import { catches } from "../src/app/catches";
import type { TrunkEntry } from "../src/app/thread";
import type { BlockingProblem } from "../src/native/types";

const render = { activity: [], work: {}, files: [], streaming: false } as never;
const lead = (id: string, live = false): TrunkEntry => ({ id, ordinal: 0, revision: 1, firstRevision: 0, summaryText: null, render,
  value: { lead: { _0: { attemptID: 1, model: "m", provider: "p", kind: "conversation", segmentID: id, blocks: [], live } } } } as never);
const call = (id: string, attempt: number, state: "now" | "done" = "done"): TrunkEntry => ({ id, ordinal: 0, revision: 1, firstRevision: 0,
  summaryText: null, render, value: { branch: { _0: { attemptID: attempt, title: "", role: "R", symbol: "code", model: "m", provider: "p",
    state, redo: 0, blocks: [] } } } } as never);
const problem = (opened_by: number, fixed_in?: number): BlockingProblem => ({ id: opened_by * 10, opened_by, text: "t", fixed_in });

test("a checked fix folds the calls after the Review through the second look", () => {
  const items = [call("a", 1), call("r", 2), lead("l"), call("c", 3), call("r2", 4), lead("end")];
  const caught = catches(items, [problem(2, 4)]);
  assert.deepEqual(caught.get("r")?.loop, { ids: ["l", "c", "r2"], calls: 2 });
  assert.equal(catches(items, [problem(2)]).get("r")?.loop, null);
});

test("nothing open or running is folded away", () => {
  const running = [call("r", 2), call("c", 3), call("r2", 4, "now")];
  assert.equal(catches(running, [problem(2, 4)]).get("r")?.loop, null);
  const found = [call("r", 2), call("c", 3), call("r2", 4)];
  assert.equal(catches(found, [problem(2, 4), problem(4)]).get("r")?.loop, null);
  const user = [call("r", 2), { ...lead("u"), value: { user: { id: "u", text: "x" } } } as never, call("r2", 4)];
  assert.equal(catches(user, [problem(2, 4)]).get("r")?.loop, null);
});

test("find shows a match in a left-out problem line in the failed call's row, and one in a fold behind its Review", async () => {
  const { matchRows } = await import("../src/app/catches");
  const failed = { id: "call", ordinal: 1, value: { branch: { _0: { endReason: "error" } } } };
  const problem = { id: "problem", ordinal: 2, value: { problem: { text: "Stopped" } } };
  const folded = { id: "fix", ordinal: 3, value: { lead: { _0: { live: false, blocks: [{}] } } } };
  const items = [failed, problem, folded] as never;
  const rows = matchRows(items, new Map([["review", { problems: [], loop: { ids: ["fix"], calls: 1 } }]]));
  assert.deepEqual(rows.get("problem"), { row: "call", fold: null });
  assert.deepEqual(rows.get("fix"), { row: "fix", fold: "review" });
  assert.equal(rows.get("call"), undefined);
  // A failed call inside a fold: its left-out problem line opens that fold too.
  const inside = matchRows(items, new Map([["review", { problems: [], loop: { ids: ["call", "fix"], calls: 2 } }]]));
  assert.deepEqual(inside.get("problem"), { row: "call", fold: "review" });
});
