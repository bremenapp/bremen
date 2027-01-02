import assert from "node:assert/strict";
import { test } from "node:test";
import type { TaskCrew } from "../src/app/model";
import { lineCounts } from "../src/app/diff";
import { roleFiles, teamRoles, workingAttempts } from "../src/app/teamRoles";
import type { AttemptFileList, ControlSnapshot, TaskUsageReport } from "../src/native/types";

const model = (provider: string) => ({ provider, account: "a", product: "p", model: "m" });
const attempt = (id: number, role: string, tokens: [number, number], ended: number | null, parent: number | null = null, writes = false) => ({
  attempt: {
    id, parent_attempt: parent, started_ms: id * 1000, ended_ms: ended, outcome: null, stop: null,
    assignment: { role, model: model(role === "lead" ? "claude" : "codex"), billing: "Subscription" as const, selection: null, writes_workspace: writes },
  },
  usage: [{ meter: "m", model: "m", input_tokens: tokens[0], output_tokens: tokens[1], cached_input_tokens: null,
    cache_creation_input_tokens: null, reasoning_output_tokens: null, cost: null, is_final: ended !== null }],
  submitted_turns: 1,
});
const report = (attempts: ReturnType<typeof attempt>[]) => ({ attempts, tokens: [] }) as unknown as TaskUsageReport;
const crew = {
  reference: null, name: null,
  members: ["lead", "coding", "review"].map((id) => ({ id, symbol: "code", name: id, model: null, effort: null, lead: id === "lead" })),
} as unknown as TaskCrew;
const label = (id: string) => ({ name: id, symbol: null });

test("roles follow the team's order, waiting members included, and the calls at work show as working", () => {
  const attempts = report([
    attempt(1, "lead", [100, 10], null),
    attempt(2, "coding", [200, 20], 3000, 1, true),
    attempt(3, "coding", [50, 5], null, 1, true),
    attempt(4, "outsider", [1, 1], 5000),
  ]);
  const control = (running_roles: { attempt_id: number }[]) => ({ running: true, running_roles }) as unknown as ControlSnapshot;
  assert.deepEqual(workingAttempts(control([]), attempts), [1]);
  assert.deepEqual(workingAttempts({ running: false } as unknown as ControlSnapshot, attempts), []);
  // The Lead works beside its running role.
  assert.deepEqual(workingAttempts(control([{ attempt_id: 3 }]), attempts), [1, 3]);
  const roles = teamRoles(attempts, crew, workingAttempts(control([{ attempt_id: 3 }]), attempts), label);
  assert.deepEqual(roles.map((r) => r.id), ["lead", "coding", "review", "outsider"]);
  assert.deepEqual(roles.map((r) => r.tokens), [110, 275, null, 2]);
  assert.deepEqual(roles.map((r) => r.working), [true, true, false, false]);
  assert.deepEqual(roles[1]!.calls.map((c) => c.attempt), [2, 3]);
  assert.equal(roles[2]!.calls.length, 0);
});

test("reported zero tokens differ from a call without a reading", () => {
  const silent = attempt(1, "coding", [0, 0], 1);
  silent.usage = [];
  const roles = teamRoles(report([silent, attempt(2, "review", [0, 0], 2)]), null, [], label);
  assert.deepEqual(roles.map(role => role.tokens), [null, 0]);
});

test("a role's context is its latest call's last reported prompt and window", () => {
  const call = attempt(1, "lead", [10, 0], 1);
  const later = attempt(2, "lead", [10, 0], null);
  later.usage = [{ ...later.usage[0]!, context_tokens: 124_000, context_window: 200_000 } as never, { ...later.usage[0]!, context_tokens: undefined } as never];
  assert.deepEqual(teamRoles(report([call, later]), null, [], label)[0]!.context, { tokens: 124_000, window: 200_000 });
  assert.equal(teamRoles(report([call]), null, [], label)[0]!.context, null);
});

test("a path changed by several calls shows once with the role's lines summed and opens the latest call", () => {
  const diff = (id: number, additions: number) => ({
    attempt_id: id, start_commit: `s${id}`, end_commit: `e${id}`,
    files: [{ path: [], display_path: "a.ts", status: "modified", additions, deletions: 1, patch: null, patch_omitted: true }],
  }) as AttemptFileList;
  const files = roleFiles([diff(2, 3), diff(5, 4)]);
  assert.equal(files.length, 1);
  assert.equal(files[0]!.attempt, 5);
  assert.deepEqual(lineCounts(files.map((f) => f.file)), { additions: 7, deletions: 2 });
});
